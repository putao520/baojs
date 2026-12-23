//! @trace REQ-BAOJS-011 Tier-1 JIT v2 static analysis.
//! Register-kind dataflow, basic-block CFG and per-step deopt classification
//! over a bytecode `Chunk`. `analyze` is filled in by the next implementation
//! step; this module currently provides the type surface and structural gate.

use std::collections::BTreeSet;

use baojs_bytecode::{BinaryOp, Chunk, Constant, Instruction, Register, UnaryOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegKind {
    Undefined,
    Null,
    Number,
    Boolean,
    TypeOfTag(u8),
    StringConst(u32),
    Unknown,
}

impl RegKind {
    pub(crate) fn placeholder(self) -> f64 {
        match self {
            Self::Undefined | Self::Number | Self::Unknown => f64::NAN,
            Self::Null | Self::Boolean | Self::TypeOfTag(_) | Self::StringConst(_) => 0.0,
        }
    }

    pub(crate) fn is_numeric_like(self) -> bool {
        matches!(
            self,
            Self::Undefined | Self::Null | Self::Number | Self::Boolean
        )
    }

    pub(crate) fn tag_code(self) -> Option<i32> {
        match self {
            Self::Undefined => Some(0),
            Self::Null => Some(1),
            Self::Number => Some(2),
            Self::Boolean => Some(3),
            _ => None,
        }
    }
}

pub(crate) fn join(a: RegKind, b: RegKind) -> RegKind {
    if a == b { a } else { RegKind::Unknown }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepAction {
    Native,
    Deopt,
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub start: usize,
    pub end: usize,
    pub successors: Vec<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct Analysis {
    pub env_at: Vec<Vec<RegKind>>,
    pub action: Vec<StepAction>,
    pub blocks: Vec<Block>,
    pub block_of: Vec<usize>,
    pub block_env: Vec<Vec<RegKind>>,
}

fn non_flushable(kind: RegKind) -> bool {
    matches!(
        kind,
        RegKind::Unknown | RegKind::TypeOfTag(_) | RegKind::StringConst(_)
    )
}

/// Classifies one instruction against `env`; on `Native`, `env` is updated
/// in place to reflect the destinations the instruction defines. On `Deopt`,
/// `env` is left untouched.
fn step(chunk: &Chunk, instruction: &Instruction, env: &mut [RegKind]) -> StepAction {
    match instruction {
        Instruction::Const { dst, constant } => {
            let kind = match chunk.constants.get(*constant as usize) {
                Some(Constant::Number(_)) => RegKind::Number,
                Some(Constant::Boolean(_)) => RegKind::Boolean,
                Some(Constant::Null) => RegKind::Null,
                Some(Constant::Undefined) => RegKind::Undefined,
                Some(Constant::String(_)) => RegKind::StringConst(*constant),
                Some(Constant::BigInt(_)) | None => return StepAction::Deopt,
            };
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::LoadReg { dst, slot } => {
            if chunk
                .locals
                .iter()
                .any(|local| local.slot == *slot && local.cell)
            {
                return StepAction::Deopt;
            }
            let kind = env[*slot as usize];
            if non_flushable(kind) {
                return StepAction::Deopt;
            }
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::Move { dst, src } => {
            let kind = env[*src as usize];
            if non_flushable(kind) {
                return StepAction::Deopt;
            }
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::StoreReg { slot, src } => {
            let local_ok = chunk.locals.iter().any(|local| {
                local.slot == *slot && local.mutable && local.initially_initialized && !local.cell
            });
            if !local_ok {
                return StepAction::Deopt;
            }
            let kind = env[*src as usize];
            if non_flushable(kind) {
                return StepAction::Deopt;
            }
            env[*slot as usize] = kind;
            StepAction::Native
        }
        Instruction::Pop { src } => {
            if chunk.locals.iter().any(|local| local.slot == *src) {
                return StepAction::Deopt;
            }
            env[*src as usize] = RegKind::Undefined;
            StepAction::Native
        }
        Instruction::Binary { dst, op, lhs, rhs } => {
            let left = env[*lhs as usize];
            let right = env[*rhs as usize];
            if left == RegKind::Unknown || right == RegKind::Unknown {
                return StepAction::Deopt;
            }
            if left.is_numeric_like() && right.is_numeric_like() {
                let kind = match op {
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::Pow
                    | BinaryOp::BitAnd
                    | BinaryOp::BitOr
                    | BinaryOp::BitXor
                    | BinaryOp::Shl
                    | BinaryOp::Shr
                    | BinaryOp::UShr => RegKind::Number,
                    BinaryOp::Less
                    | BinaryOp::LessEq
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEq
                    | BinaryOp::StrictEq
                    | BinaryOp::StrictNe => RegKind::Boolean,
                    BinaryOp::Equal | BinaryOp::NotEqual => return StepAction::Deopt,
                };
                env[*dst as usize] = kind;
                return StepAction::Native;
            }
            let string_compare = matches!(
                (left, right),
                (RegKind::TypeOfTag(_), RegKind::StringConst(_))
                    | (RegKind::StringConst(_), RegKind::TypeOfTag(_))
                    | (RegKind::StringConst(_), RegKind::StringConst(_))
            );
            if string_compare && matches!(op, BinaryOp::StrictEq | BinaryOp::StrictNe) {
                env[*dst as usize] = RegKind::Boolean;
                StepAction::Native
            } else {
                StepAction::Deopt
            }
        }
        Instruction::Unary { dst, op, src } => {
            let kind = env[*src as usize];
            match op {
                UnaryOp::Plus | UnaryOp::Minus => {
                    if kind.is_numeric_like() {
                        env[*dst as usize] = RegKind::Number;
                        StepAction::Native
                    } else {
                        StepAction::Deopt
                    }
                }
                UnaryOp::Not => {
                    if kind.is_numeric_like()
                        || matches!(kind, RegKind::StringConst(_) | RegKind::TypeOfTag(_))
                    {
                        env[*dst as usize] = RegKind::Boolean;
                        StepAction::Native
                    } else {
                        StepAction::Deopt
                    }
                }
                UnaryOp::BitNot => {
                    if kind.is_numeric_like() {
                        env[*dst as usize] = RegKind::Number;
                        StepAction::Native
                    } else {
                        StepAction::Deopt
                    }
                }
                UnaryOp::Void => {
                    if kind == RegKind::Unknown {
                        StepAction::Deopt
                    } else {
                        env[*dst as usize] = RegKind::Undefined;
                        StepAction::Native
                    }
                }
                UnaryOp::TypeOf => {
                    let tag = match kind {
                        RegKind::Undefined => 0,
                        RegKind::Null => 1,
                        RegKind::Boolean => 2,
                        RegKind::Number => 3,
                        _ => return StepAction::Deopt,
                    };
                    env[*dst as usize] = RegKind::TypeOfTag(tag);
                    StepAction::Native
                }
            }
        }
        Instruction::Jump { .. } => StepAction::Native,
        Instruction::JumpIfFalse { condition, .. } | Instruction::JumpIfTrue { condition, .. } => {
            if non_flushable(env[*condition as usize]) {
                StepAction::Deopt
            } else {
                StepAction::Native
            }
        }
        Instruction::Return { src } => {
            if non_flushable(env[*src as usize]) {
                StepAction::Deopt
            } else {
                StepAction::Native
            }
        }
        Instruction::ReturnUndefined => StepAction::Native,
        _ => StepAction::Deopt,
    }
}

fn join_env_into(acc: &mut [RegKind], other: &[RegKind]) {
    for (slot, kind) in acc.iter_mut().zip(other) {
        *slot = join(*slot, *kind);
    }
}

fn transfer_block(
    chunk: &Chunk,
    start: usize,
    end: usize,
    input: Vec<RegKind>,
) -> (Vec<RegKind>, bool, usize) {
    let mut env = input;
    for pc in start..end {
        if step(chunk, &chunk.instructions[pc], &mut env) == StepAction::Deopt {
            return (env, true, pc + 1);
        }
    }
    (env, false, end)
}

fn block_control_successors(
    chunk: &Chunk,
    blocks: &[Block],
    block_of: &[usize],
) -> Vec<Vec<usize>> {
    let n = chunk.instructions.len();
    let mut control = vec![Vec::new(); blocks.len()];
    for (b, block) in blocks.iter().enumerate() {
        let last = block.end - 1;
        let succ = &mut control[b];
        match &chunk.instructions[last] {
            Instruction::Jump { target } => succ.push(block_of[*target as usize]),
            Instruction::JumpIfFalse { target, .. } | Instruction::JumpIfTrue { target, .. } => {
                let taken = block_of[*target as usize];
                succ.push(taken);
                if last + 1 < n {
                    let fallthrough = block_of[last + 1];
                    if fallthrough != taken {
                        succ.push(fallthrough);
                    }
                }
            }
            Instruction::Return { .. } | Instruction::ReturnUndefined => {}
            _ => {
                if last + 1 < n {
                    succ.push(block_of[last + 1]);
                }
            }
        }
    }
    control
}

fn instruction_uses_defs(
    instruction: &Instruction,
    action: StepAction,
) -> (Vec<Register>, Vec<Register>) {
    if action == StepAction::Deopt {
        let mut uses = Vec::new();
        instruction_registers(instruction, &mut uses);
        return (uses, Vec::new());
    }
    match instruction {
        Instruction::Const { dst, .. } => (Vec::new(), vec![*dst]),
        Instruction::LoadReg { dst, slot } => (vec![*slot], vec![*dst]),
        Instruction::Move { dst, src } => (vec![*src], vec![*dst]),
        Instruction::StoreReg { slot, src } => (vec![*src], vec![*slot]),
        Instruction::Pop { src } => (Vec::new(), vec![*src]),
        Instruction::Binary { dst, lhs, rhs, .. } => (vec![*lhs, *rhs], vec![*dst]),
        Instruction::Unary { dst, src, .. } => (vec![*src], vec![*dst]),
        Instruction::JumpIfFalse { condition, .. } | Instruction::JumpIfTrue { condition, .. } => {
            (vec![*condition], Vec::new())
        }
        Instruction::Return { src } => (vec![*src], Vec::new()),
        _ => (Vec::new(), Vec::new()),
    }
}

/// Computes the natural successors of `pc` inside the instruction stream.
///
/// Deopt points are intentionally *not* treated as having no successors: after
/// deopt the interpreter resumes execution at the next instruction, so liveness
/// must keep propagating along the natural edges. Otherwise a register that is
/// read again by the interpreter after a deopt (and whose env kind is
/// non-flushable, e.g. `TypeOfTag` / `StringConst` / `Unknown`) would be
/// considered dead at the deopt point and silently accepted, breaking the
/// register-value consistency contract between the JIT and the interpreter
/// continuation (REQ-BAOJS-011).
fn pc_successors(chunk: &Chunk, pc: usize) -> Vec<usize> {
    let n = chunk.instructions.len();
    match &chunk.instructions[pc] {
        Instruction::Jump { target } => vec![*target as usize],
        Instruction::JumpIfFalse { target, .. } | Instruction::JumpIfTrue { target, .. } => {
            let mut succ = vec![*target as usize];
            if pc + 1 < n {
                succ.push(pc + 1);
            }
            succ
        }
        Instruction::Return { .. } | Instruction::ReturnUndefined => Vec::new(),
        _ => {
            if pc + 1 < n {
                vec![pc + 1]
            } else {
                Vec::new()
            }
        }
    }
}

pub(crate) fn analyze(chunk: &Chunk) -> Result<Analysis, &'static str> {
    let registers = chunk.registers as usize;
    let n = chunk.instructions.len();
    if n == 0 {
        return Ok(Analysis {
            env_at: Vec::new(),
            action: Vec::new(),
            blocks: Vec::new(),
            block_of: Vec::new(),
            block_env: Vec::new(),
        });
    }

    let mut entry_env = vec![RegKind::Undefined; registers];
    for slot in entry_env.iter_mut().take(chunk.parameters as usize) {
        *slot = RegKind::Number;
    }

    let mut leaders = BTreeSet::new();
    leaders.insert(0usize);
    for (pc, instruction) in chunk.instructions.iter().enumerate() {
        match instruction {
            Instruction::Jump { target }
            | Instruction::JumpIfFalse { target, .. }
            | Instruction::JumpIfTrue { target, .. } => {
                let target = *target as usize;
                if target >= n {
                    return Err("jump target out of range");
                }
                leaders.insert(target);
                if pc + 1 < n {
                    leaders.insert(pc + 1);
                }
            }
            Instruction::Return { .. } | Instruction::ReturnUndefined => {
                if pc + 1 < n {
                    leaders.insert(pc + 1);
                }
            }
            _ => {}
        }
    }
    let leader_list: Vec<usize> = leaders.into_iter().collect();

    let mut blocks: Vec<Block> = Vec::with_capacity(leader_list.len());
    let mut block_of = vec![usize::MAX; n];
    for (index, start) in leader_list.iter().enumerate() {
        let start = *start;
        let end = if index + 1 < leader_list.len() {
            leader_list[index + 1]
        } else {
            n
        };
        for pc in start..end {
            block_of[pc] = index;
        }
        blocks.push(Block {
            start,
            end,
            successors: Vec::new(),
        });
    }
    let control_successors = block_control_successors(chunk, &blocks, &block_of);
    let m = blocks.len();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); m];
    for (b, succ) in control_successors.iter().enumerate() {
        for &s in succ {
            preds[s].push(b);
        }
    }

    let entry_block = block_of[0];
    let mut block_in: Vec<Option<Vec<RegKind>>> = vec![None; m];
    let mut block_out: Vec<Vec<RegKind>> = vec![vec![RegKind::Unknown; registers]; m];
    let mut truncated = vec![false; m];
    let mut eff_end: Vec<usize> = blocks.iter().map(|block| block.end).collect();
    let mut rounds = 0usize;
    loop {
        rounds += 1;
        if rounds > 100_000 {
            return Err("cfg dataflow did not converge");
        }
        let mut changed = false;
        for b in 0..m {
            let incoming = if b == entry_block {
                let mut acc = entry_env.clone();
                for &p in &preds[b] {
                    if block_in[p].is_some() && !truncated[p] {
                        join_env_into(&mut acc, &block_out[p]);
                    }
                }
                Some(acc)
            } else {
                let mut acc: Option<Vec<RegKind>> = None;
                for &p in &preds[b] {
                    if block_in[p].is_some() && !truncated[p] {
                        match &mut acc {
                            None => acc = Some(block_out[p].clone()),
                            Some(existing) => join_env_into(existing, &block_out[p]),
                        }
                    }
                }
                acc
            };
            let Some(new_in) = incoming else {
                if block_in[b].is_some() {
                    block_in[b] = None;
                    changed = true;
                }
                continue;
            };
            let input_changed = block_in[b].as_ref() != Some(&new_in);
            let (out, trunc, end_pc) =
                transfer_block(chunk, blocks[b].start, blocks[b].end, new_in.clone());
            if input_changed {
                block_in[b] = Some(new_in);
                changed = true;
            }
            if out != block_out[b] || trunc != truncated[b] || end_pc != eff_end[b] {
                block_out[b] = out;
                truncated[b] = trunc;
                eff_end[b] = end_pc;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut old_to_new = vec![usize::MAX; m];
    let mut new_blocks: Vec<Block> = Vec::new();
    let mut block_env: Vec<Vec<RegKind>> = Vec::new();
    for b in 0..m {
        if block_in[b].is_none() {
            continue;
        }
        old_to_new[b] = new_blocks.len();
        new_blocks.push(Block {
            start: blocks[b].start,
            end: eff_end[b],
            successors: Vec::new(),
        });
        block_env.push(block_in[b].clone().unwrap_or_default());
    }
    for b in 0..m {
        let new_index = old_to_new[b];
        if new_index == usize::MAX {
            continue;
        }
        if truncated[b] {
            continue;
        }
        let succ: Vec<usize> = control_successors[b]
            .iter()
            .filter(|s| old_to_new[**s] != usize::MAX)
            .map(|s| old_to_new[*s])
            .collect();
        new_blocks[new_index].successors = succ;
    }
    let mut new_block_of = vec![usize::MAX; n];
    let mut reachable = vec![false; n];
    let mut env_at = vec![vec![RegKind::Unknown; registers]; n];
    let mut action = vec![StepAction::Deopt; n];
    for b in 0..m {
        if old_to_new[b] == usize::MAX {
            continue;
        }
        let new_index = old_to_new[b];
        for pc in new_blocks[new_index].start..new_blocks[new_index].end {
            new_block_of[pc] = new_index;
            reachable[pc] = true;
        }
        let mut env = block_env[new_index].clone();
        for pc in new_blocks[new_index].start..new_blocks[new_index].end {
            env_at[pc] = env.clone();
            let outcome = step(chunk, &chunk.instructions[pc], &mut env);
            action[pc] = outcome;
            if outcome == StepAction::Deopt {
                break;
            }
        }
    }

    let mut live_in: Vec<Vec<bool>> = vec![vec![false; registers]; n];
    loop {
        let mut changed = false;
        for pc in (0..n).rev() {
            let mut out_live = vec![false; registers];
            for succ in pc_successors(chunk, pc) {
                for (slot, live) in out_live.iter_mut().enumerate() {
                    *live |= live_in[succ][slot];
                }
            }
            let (uses, defs) = instruction_uses_defs(&chunk.instructions[pc], action[pc]);
            let mut new_in = out_live;
            for def in defs {
                new_in[def as usize] = false;
            }
            for used in uses {
                new_in[used as usize] = true;
            }
            if new_in != live_in[pc] {
                live_in[pc] = new_in;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for pc in 0..n {
        if !reachable[pc] || action[pc] != StepAction::Deopt {
            continue;
        }
        for (slot, live) in live_in[pc].iter().enumerate() {
            if *live && non_flushable(env_at[pc][slot]) {
                return Err("deopt point has non-flushable live register");
            }
        }
    }

    Ok(Analysis {
        env_at,
        action,
        blocks: new_blocks,
        block_of: new_block_of,
        block_env,
    })
}

pub(crate) fn structural_ok(chunk: &Chunk) -> Result<(), &'static str> {
    if chunk.generator_state_slot.is_some()
        || chunk.is_async
        || !chunk.handlers.is_empty()
        || chunk.arguments_slot.is_some()
    {
        return Err("chunk uses unsupported generator/async/exception/arguments features");
    }
    if chunk.parameter_map.iter().any(|m| m.is_some()) {
        return Err("chunk has mapped parameters");
    }
    let registers = chunk.registers as usize;
    if chunk.parameters as usize > registers {
        return Err("parameter count exceeds register count");
    }
    for i in 0..chunk.parameters {
        let ok = chunk.locals.iter().any(|local| {
            local.slot == i && local.mutable && !local.cell && local.initially_initialized
        });
        if !ok {
            return Err("parameter local missing or unsupported");
        }
    }
    if chunk
        .locals
        .iter()
        .any(|local| local.slot as usize >= registers)
    {
        return Err("local slot out of register range");
    }
    let mut regs = Vec::new();
    for instruction in &chunk.instructions {
        regs.clear();
        instruction_registers(instruction, &mut regs);
        if regs.iter().any(|r| *r as usize >= registers) {
            return Err("instruction register operand out of range");
        }
    }
    Ok(())
}

pub(crate) fn chunk_supported(chunk: &Chunk) -> bool {
    structural_ok(chunk).is_ok() && analyze(chunk).is_ok()
}

pub(crate) fn type_of_token_string(tag: u8) -> &'static str {
    match tag {
        0 => "undefined",
        1 => "object",
        2 => "boolean",
        3 => "number",
        _ => "",
    }
}

pub(crate) fn type_of_tag_equals_string(chunk: &Chunk, tag: u8, const_idx: u32) -> Option<bool> {
    match chunk.constants.get(const_idx as usize) {
        Some(Constant::String(units)) => {
            let expected: Vec<u16> = type_of_token_string(tag).encode_utf16().collect();
            Some(units == &expected)
        }
        _ => None,
    }
}

/// Pushes every register operand of `instruction` onto `out`.
fn instruction_registers(instruction: &Instruction, out: &mut Vec<Register>) {
    match instruction {
        Instruction::Const { dst, .. }
        | Instruction::MakeFunction { dst, .. }
        | Instruction::GetGlobal { dst, .. }
        | Instruction::GetGlobalOrUndefined { dst, .. }
        | Instruction::TypeOfGlobal { dst, .. }
        | Instruction::LoadSelf { dst }
        | Instruction::NewObject { dst }
        | Instruction::NewArray { dst, .. }
        | Instruction::SuperProp { dst, .. }
        | Instruction::LoadNewTarget { dst }
        | Instruction::LoadThis { dst }
        | Instruction::GetUpvalue { dst, .. }
        | Instruction::LoadArg { dst, .. }
        | Instruction::ArgCount { dst }
        | Instruction::RestArgs { dst, .. }
        | Instruction::GeneratorCreate { dst, .. } => out.push(*dst),

        Instruction::ReturnUndefined => {}

        Instruction::LoadReg { dst, slot }
        | Instruction::Move { dst, src: slot }
        | Instruction::Unary { dst, src: slot, .. }
        | Instruction::GetProp {
            dst, object: slot, ..
        }
        | Instruction::ToPropertyKey { dst, src: slot }
        | Instruction::ClassProto { dst, parent: slot }
        | Instruction::SuperElem { dst, key: slot }
        | Instruction::OwnKeys { dst, source: slot }
        | Instruction::IterValues { dst, source: slot }
        | Instruction::DestructureElem {
            dst, source: slot, ..
        }
        | Instruction::ArrayRest {
            dst, source: slot, ..
        }
        | Instruction::CopyDataProperties { dst, source: slot }
        | Instruction::GetIterator { dst, source: slot }
        | Instruction::IteratorNext {
            dst,
            iterator: slot,
        }
        | Instruction::IteratorClose {
            dst,
            iterator: slot,
            ..
        }
        | Instruction::GetAsyncIterator { dst, source: slot }
        | Instruction::AsyncIteratorClose {
            dst,
            iterator: slot,
            ..
        }
        | Instruction::SuperCallRest { dst, rest: slot } => {
            out.push(*dst);
            out.push(*slot);
        }

        Instruction::StoreReg { slot, src } | Instruction::InitReg { slot, src } => {
            out.push(*slot);
            out.push(*src);
        }

        Instruction::Binary { dst, lhs, rhs, .. } => {
            out.push(*dst);
            out.push(*lhs);
            out.push(*rhs);
        }

        Instruction::Jump { .. } | Instruction::TryPush { .. } | Instruction::TryPop => {}
        Instruction::JumpIfFalse { condition, .. }
        | Instruction::JumpIfTrue { condition, .. }
        | Instruction::JumpIfNullish { condition, .. }
        | Instruction::JumpIfUndefined { condition, .. } => out.push(*condition),

        Instruction::Call {
            dst,
            function,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.extend(args.iter().copied());
        }

        Instruction::CallMethod {
            dst,
            function,
            this,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*this);
            out.extend(args.iter().copied());
        }

        Instruction::CallSpread {
            dst,
            function,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*args);
        }

        Instruction::CallMethodSpread {
            dst,
            function,
            this,
            args,
        } => {
            out.push(*dst);
            out.push(*function);
            out.push(*this);
            out.push(*args);
        }

        Instruction::Return { src }
        | Instruction::Pop { src }
        | Instruction::SetGlobal { src, .. }
        | Instruction::InitGlobal { src, .. }
        | Instruction::DefineGlobal { src, .. }
        | Instruction::Throw { src }
        | Instruction::SetUpvalue { src, .. }
        | Instruction::SetSelf { src } => out.push(*src),

        Instruction::SetProp { object, src, .. } | Instruction::DefineProp { object, src, .. } => {
            out.push(*object);
            out.push(*src);
        }

        Instruction::GetElem { dst, object, key } => {
            out.push(*dst);
            out.push(*object);
            out.push(*key);
        }

        Instruction::SetElem { object, key, src }
        | Instruction::DefineElem { object, key, src } => {
            out.push(*object);
            out.push(*key);
            out.push(*src);
        }

        Instruction::ResetLexical { slots } | Instruction::FreshCell { slots } => {
            out.extend(slots.iter().copied());
        }

        Instruction::Construct { dst, callee, args } => {
            out.push(*dst);
            out.push(*callee);
            out.extend(args.iter().copied());
        }

        Instruction::InstanceOf { dst, value, ctor } => {
            out.push(*dst);
            out.push(*value);
            out.push(*ctor);
        }

        Instruction::DeleteProp { dst, object, .. } => {
            out.push(*dst);
            out.push(*object);
        }

        Instruction::DeleteElem {
            dst, object, key, ..
        } => {
            out.push(*dst);
            out.push(*object);
            out.push(*key);
        }

        Instruction::ClassConstructor {
            dst, proto, parent, ..
        } => {
            out.push(*dst);
            out.push(*proto);
            out.push(*parent);
        }

        Instruction::MakeMethod { dst, home, .. } => {
            out.push(*dst);
            out.push(*home);
        }

        Instruction::SuperCall { dst, args } => {
            out.push(*dst);
            out.extend(args.iter().copied());
        }

        Instruction::ObjectRest {
            dst,
            source,
            excluded,
        } => {
            out.push(*dst);
            out.push(*source);
            out.push(*excluded);
        }

        Instruction::Yield { dst, value, .. } | Instruction::Await { dst, value, .. } => {
            out.push(*dst);
            out.push(*value);
        }

        Instruction::AppendIterable {
            dst,
            array,
            iterable,
        } => {
            out.push(*dst);
            out.push(*array);
            out.push(*iterable);
        }

        Instruction::ConstructSpread { dst, callee, args } => {
            out.push(*dst);
            out.push(*callee);
            out.push(*args);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baojs_bytecode::Local;

    #[test]
    fn reg_kind_join_placeholder_and_tag_code() {
        assert_eq!(join(RegKind::Number, RegKind::Number), RegKind::Number);
        assert_eq!(join(RegKind::Number, RegKind::Null), RegKind::Unknown);
        assert!(RegKind::Undefined.placeholder().is_nan());
        assert!(RegKind::Number.placeholder().is_nan());
        assert!(RegKind::Unknown.placeholder().is_nan());
        assert_eq!(RegKind::Null.placeholder(), 0.0);
        assert_eq!(RegKind::Boolean.placeholder(), 0.0);
        assert_eq!(RegKind::TypeOfTag(3).placeholder(), 0.0);
        assert_eq!(RegKind::StringConst(0).placeholder(), 0.0);
        assert_eq!(RegKind::Undefined.tag_code(), Some(0));
        assert_eq!(RegKind::Null.tag_code(), Some(1));
        assert_eq!(RegKind::Number.tag_code(), Some(2));
        assert_eq!(RegKind::Boolean.tag_code(), Some(3));
        assert_eq!(RegKind::Unknown.tag_code(), None);
        assert_eq!(RegKind::TypeOfTag(2).tag_code(), None);
        assert_eq!(RegKind::StringConst(1).tag_code(), None);
        assert!(RegKind::Undefined.is_numeric_like());
        assert!(RegKind::Null.is_numeric_like());
        assert!(RegKind::Number.is_numeric_like());
        assert!(RegKind::Boolean.is_numeric_like());
        assert!(!RegKind::Unknown.is_numeric_like());
        assert!(!RegKind::TypeOfTag(2).is_numeric_like());
        assert!(!RegKind::StringConst(0).is_numeric_like());
    }

    #[test]
    fn structural_ok_accepts_plain_params_and_rejects_unsupported_shapes() {
        let mut chunk = Chunk::default();
        chunk.registers = 1;
        chunk.parameters = 1;
        chunk.locals = vec![Local {
            slot: 0,
            mutable: true,
            initially_initialized: true,
            cell: false,
        }];
        assert_eq!(structural_ok(&chunk), Ok(()));

        let mut no_local = chunk.clone();
        no_local.locals.clear();
        assert!(structural_ok(&no_local).is_err());

        let mut generator = chunk.clone();
        generator.generator_state_slot = Some(0);
        assert!(structural_ok(&generator).is_err());

        let mut cell_param = chunk.clone();
        cell_param.locals[0].cell = true;
        assert!(structural_ok(&cell_param).is_err());
    }

    #[test]
    fn type_of_tag_equals_string_matches_number_and_bigint() {
        let mut chunk = Chunk::default();
        let number: Vec<u16> = "number".encode_utf16().collect();
        let bigint: Vec<u16> = "bigint".encode_utf16().collect();
        chunk.constants = vec![Constant::String(number), Constant::String(bigint)];
        assert_eq!(type_of_tag_equals_string(&chunk, 3, 0), Some(true));
        assert_eq!(type_of_tag_equals_string(&chunk, 2, 0), Some(false));
        assert_eq!(type_of_tag_equals_string(&chunk, 3, 1), Some(false));
        assert_eq!(type_of_tag_equals_string(&chunk, 255, 1), Some(false));
        assert_eq!(type_of_tag_equals_string(&chunk, 3, 99), None);
    }

    fn simple_local(slot: Register) -> Local {
        Local {
            slot,
            mutable: true,
            initially_initialized: true,
            cell: false,
        }
    }

    fn num(n: f64) -> Constant {
        Constant::Number(n)
    }

    #[test]
    fn linear_numeric_is_native() {
        let mut chunk = Chunk::default();
        chunk.registers = 4;
        chunk.locals = vec![simple_local(0)];
        chunk.constants = vec![num(1.0), num(2.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::StoreReg { slot: 0, src: 1 },
            Instruction::LoadReg { dst: 2, slot: 0 },
            Instruction::Const {
                dst: 1,
                constant: 1,
            },
            Instruction::Binary {
                dst: 3,
                op: BinaryOp::Sub,
                lhs: 2,
                rhs: 1,
            },
            Instruction::Return { src: 3 },
        ];
        let analysis = analyze(&chunk).expect("linear numeric chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[5][3], RegKind::Number);
        assert_eq!(analysis.block_env[0][0], RegKind::Undefined);
    }

    #[test]
    fn unsupported_getprop_is_deopt_point_with_flushable_kinds() {
        let mut chunk = Chunk::default();
        chunk.registers = 4;
        chunk.locals = vec![simple_local(0)];
        chunk.constants = vec![num(1.0), Constant::String(vec![120])];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::StoreReg { slot: 0, src: 1 },
            Instruction::GetProp {
                dst: 2,
                object: 0,
                name: 1,
            },
            Instruction::Return { src: 2 },
        ];
        let analysis = analyze(&chunk).expect("flushable deopt point should analyze");
        assert_eq!(analysis.action[2], StepAction::Deopt);
        assert_eq!(analysis.action[3], StepAction::Deopt);
        assert_eq!(analysis.blocks.len(), 1);
        assert_eq!(analysis.blocks[0].end, 3);
        assert_eq!(analysis.block_of[3], usize::MAX);
    }

    #[test]
    fn loop_backedge_kinds_join_to_number() {
        let mut chunk = Chunk::default();
        chunk.registers = 6;
        chunk.locals = vec![simple_local(0)];
        chunk.constants = vec![num(0.0), num(3.0), num(1.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::StoreReg { slot: 0, src: 1 },
            Instruction::LoadReg { dst: 2, slot: 0 },
            Instruction::Const {
                dst: 3,
                constant: 1,
            },
            Instruction::Binary {
                dst: 1,
                op: BinaryOp::Less,
                lhs: 2,
                rhs: 3,
            },
            Instruction::JumpIfFalse {
                condition: 1,
                target: 11,
            },
            Instruction::LoadReg { dst: 2, slot: 0 },
            Instruction::Const {
                dst: 3,
                constant: 2,
            },
            Instruction::Binary {
                dst: 4,
                op: BinaryOp::Add,
                lhs: 2,
                rhs: 3,
            },
            Instruction::StoreReg { slot: 0, src: 4 },
            Instruction::Jump { target: 2 },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("numeric loop should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        let loop_index = analysis
            .blocks
            .iter()
            .position(|block| block.start == 2)
            .expect("loop header block");
        assert_eq!(analysis.block_env[loop_index][0], RegKind::Number);
    }

    #[test]
    fn type_of_bigint_wrapper_pattern_is_native() {
        let bigint: Vec<u16> = "bigint".encode_utf16().collect();
        let mut chunk = Chunk::default();
        chunk.registers = 8;
        chunk.locals = vec![simple_local(0)];
        chunk.constants = vec![num(1.0), Constant::String(bigint), num(1.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::StoreReg { slot: 0, src: 1 },
            Instruction::LoadReg { dst: 2, slot: 0 },
            Instruction::Unary {
                dst: 3,
                op: UnaryOp::Minus,
                src: 2,
            },
            Instruction::Unary {
                dst: 4,
                op: UnaryOp::TypeOf,
                src: 3,
            },
            Instruction::Const {
                dst: 5,
                constant: 1,
            },
            Instruction::Binary {
                dst: 6,
                op: BinaryOp::StrictEq,
                lhs: 4,
                rhs: 5,
            },
            Instruction::JumpIfFalse {
                condition: 6,
                target: 11,
            },
            Instruction::Const {
                dst: 7,
                constant: 2,
            },
            Instruction::Binary {
                dst: 6,
                op: BinaryOp::Add,
                lhs: 2,
                rhs: 7,
            },
            Instruction::StoreReg { slot: 0, src: 6 },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("type-of wrapper should analyze");
        assert!(
            analysis.action[4..7]
                .iter()
                .all(|a| *a == StepAction::Native)
        );
        assert_eq!(analysis.env_at[5][4], RegKind::TypeOfTag(3));
        assert_eq!(analysis.env_at[6][5], RegKind::StringConst(1));
    }

    #[test]
    fn deopt_with_live_unknown_is_rejected() {
        let mut chunk = Chunk::default();
        chunk.registers = 4;
        chunk.constants = vec![
            num(1.0),
            Constant::Undefined,
            num(3.0),
            Constant::String(vec![120]),
        ];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::JumpIfFalse {
                condition: 1,
                target: 4,
            },
            Instruction::Const {
                dst: 1,
                constant: 1,
            },
            Instruction::Jump { target: 5 },
            Instruction::Const {
                dst: 1,
                constant: 2,
            },
            Instruction::GetProp {
                dst: 2,
                object: 1,
                name: 3,
            },
            Instruction::Return { src: 2 },
        ];
        assert!(analyze(&chunk).is_err());
    }

    #[test]
    fn structural_and_deopt_skip_unreachable_code() {
        let mut chunk = Chunk::default();
        chunk.registers = 2;
        chunk.constants = vec![num(1.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::ReturnUndefined,
            Instruction::Const {
                dst: 0,
                constant: 0,
            },
        ];
        let analysis = analyze(&chunk).expect("unreachable tail should analyze");
        assert_eq!(analysis.action[1], StepAction::Native);
        assert_eq!(analysis.action[2], StepAction::Deopt);
        assert_eq!(analysis.block_of[2], usize::MAX);
        assert_eq!(analysis.env_at[2], vec![RegKind::Unknown, RegKind::Unknown]);
    }

    #[test]
    fn params_entry_kind_is_number() {
        let mut chunk = Chunk::default();
        chunk.registers = 3;
        chunk.parameters = 1;
        chunk.locals = vec![simple_local(0)];
        chunk.constants = vec![num(2.0)];
        chunk.instructions = vec![
            Instruction::LoadReg { dst: 1, slot: 0 },
            Instruction::Const {
                dst: 2,
                constant: 0,
            },
            Instruction::Binary {
                dst: 2,
                op: BinaryOp::Mul,
                lhs: 1,
                rhs: 2,
            },
            Instruction::Return { src: 2 },
        ];
        let analysis = analyze(&chunk).expect("param chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[0][0], RegKind::Number);
    }

    #[test]
    fn deopt_with_live_typeof_tag_reading_after_is_rejected() {
        let mut chunk = Chunk::default();
        chunk.registers = 6;
        chunk.constants = vec![
            num(1.0),
            Constant::String(vec![110, 117, 109, 98, 101, 114]),
        ];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Unary {
                dst: 2,
                op: UnaryOp::TypeOf,
                src: 1,
            },
            Instruction::GetGlobal { dst: 3, name: 1 },
            Instruction::Return { src: 2 },
        ];
        assert!(analyze(&chunk).is_err());
    }
}
