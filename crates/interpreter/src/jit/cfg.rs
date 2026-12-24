//! @trace REQ-BAOJS-011 Tier-1 JIT v3 static analysis.
//! Register-kind dataflow, basic-block CFG and per-step deopt classification
//! over a bytecode `Chunk` (design: docs/jit-stage-b-design.md §1 and A.5).
//! Registers classify as SSA numeric-like kinds or slot-resident kinds; any
//! register that can hold a slot-resident kind at a reachable pc is
//! slot-resident for the whole function (`Analysis::slot_resident`).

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
    Heap,
    Unknown,
}

impl RegKind {
    pub(crate) fn placeholder(self) -> f64 {
        match self {
            Self::Undefined | Self::Number | Self::Unknown => f64::NAN,
            Self::Null | Self::Boolean | Self::TypeOfTag(_) | Self::StringConst(_) | Self::Heap => {
                0.0
            }
        }
    }

    pub(crate) fn is_numeric_like(self) -> bool {
        matches!(
            self,
            Self::Undefined | Self::Null | Self::Number | Self::Boolean
        )
    }

    /// True for the SSA numeric-like kinds (represented by a CLIF `F64` placeholder).
    pub(crate) fn is_ssa(self) -> bool {
        self.is_numeric_like()
    }

    /// True for the slot-resident kinds: the authoritative value lives in the
    /// frame register array and no deopt flush is needed.
    pub(crate) fn is_slot(self) -> bool {
        matches!(self, Self::StringConst(_) | Self::Heap | Self::Unknown)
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
    if a == b {
        a
    } else if a.is_slot() && b.is_slot() {
        RegKind::Heap
    } else if a.is_numeric_like() && b.is_numeric_like() {
        RegKind::Unknown
    } else {
        RegKind::Heap
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepAction {
    Native,
    Deopt,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub start: usize,
    pub end: usize,
    pub successors: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub env_at: Vec<Vec<RegKind>>,
    pub action: Vec<StepAction>,
    pub blocks: Vec<Block>,
    pub block_of: Vec<usize>,
    pub block_env: Vec<Vec<RegKind>>,
    /// Per register: true iff any reachable pc classifies the register as a
    /// slot-resident kind (`StringConst`, `Heap` or `Unknown`). Once a register
    /// is slot-resident its authoritative value is the frame slot for the whole
    /// function, so native code never needs to flush it at a deopt point.
    pub slot_resident: Vec<bool>,
}

/// Classifies one instruction against `env`; on `Native`, `env` is updated
/// in place to reflect the destinations the instruction defines. On `Deopt`,
/// `env` is left untouched.
pub(crate) fn step(chunk: &Chunk, instruction: &Instruction, env: &mut [RegKind]) -> StepAction {
    match instruction {
        Instruction::Const { dst, constant } => {
            let kind = match chunk.constants.get(*constant as usize) {
                Some(Constant::Number(_)) => RegKind::Number,
                Some(Constant::Boolean(_)) => RegKind::Boolean,
                Some(Constant::Null) => RegKind::Null,
                Some(Constant::Undefined) => RegKind::Undefined,
                Some(Constant::String(_)) => RegKind::StringConst(*constant),
                Some(Constant::BigInt(_)) => RegKind::Heap,
                None => return StepAction::Deopt,
            };
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::LoadReg { dst, slot } => {
            let kind = if chunk
                .locals
                .iter()
                .any(|local| local.slot == *slot && local.cell)
            {
                RegKind::Heap
            } else {
                env[*slot as usize]
            };
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::Move { dst, src } => {
            let kind = env[*src as usize];
            env[*dst as usize] = kind;
            StepAction::Native
        }
        Instruction::StoreReg { slot, src } => {
            let local_ok = chunk
                .locals
                .iter()
                .any(|local| local.slot == *slot && local.mutable && local.initially_initialized);
            if !local_ok {
                return StepAction::Deopt;
            }
            let is_cell = chunk
                .locals
                .iter()
                .any(|local| local.slot == *slot && local.cell);
            if !is_cell {
                let kind = env[*src as usize];
                env[*slot as usize] = kind;
            }
            StepAction::Native
        }
        Instruction::InitReg { slot, src } => {
            if !chunk.locals.iter().any(|local| local.slot == *slot) {
                return StepAction::Deopt;
            }
            let kind = env[*src as usize];
            env[*slot as usize] = kind;
            StepAction::Native
        }
        Instruction::ResetLexical { slots } => {
            let all_lexical = slots.iter().all(|slot| {
                chunk
                    .locals
                    .iter()
                    .any(|local| local.slot == *slot && !local.initially_initialized)
            });
            if !all_lexical {
                return StepAction::Deopt;
            }
            for slot in slots {
                env[*slot as usize] = RegKind::Undefined;
            }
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
            if left.is_ssa() && right.is_ssa() {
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
                return StepAction::Native;
            }
            if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
                return StepAction::Deopt;
            }
            env[*dst as usize] = RegKind::Heap;
            StepAction::Native
        }
        Instruction::Unary { dst, op, src } => {
            let kind = env[*src as usize];
            let result = match kind {
                RegKind::Undefined | RegKind::Null | RegKind::Number | RegKind::Boolean => match op
                {
                    UnaryOp::Plus | UnaryOp::Minus | UnaryOp::BitNot => RegKind::Number,
                    UnaryOp::Not => RegKind::Boolean,
                    UnaryOp::Void => RegKind::Undefined,
                    UnaryOp::TypeOf => RegKind::TypeOfTag(match kind {
                        RegKind::Undefined => 0,
                        RegKind::Null => 1,
                        RegKind::Boolean => 2,
                        RegKind::Number => 3,
                        _ => return StepAction::Deopt,
                    }),
                },
                RegKind::TypeOfTag(_) => match op {
                    UnaryOp::Not => RegKind::Boolean,
                    UnaryOp::Void => RegKind::Undefined,
                    UnaryOp::TypeOf => RegKind::Heap,
                    UnaryOp::Plus | UnaryOp::Minus | UnaryOp::BitNot => return StepAction::Deopt,
                },
                RegKind::StringConst(_) => match op {
                    UnaryOp::Not => RegKind::Boolean,
                    UnaryOp::Plus
                    | UnaryOp::Minus
                    | UnaryOp::BitNot
                    | UnaryOp::Void
                    | UnaryOp::TypeOf => RegKind::Heap,
                },
                RegKind::Heap | RegKind::Unknown => RegKind::Heap,
            };
            env[*dst as usize] = result;
            StepAction::Native
        }
        Instruction::Jump { .. } => StepAction::Native,
        Instruction::JumpIfFalse { .. } | Instruction::JumpIfTrue { .. } => StepAction::Native,
        Instruction::Return { src } => {
            if matches!(env[*src as usize], RegKind::TypeOfTag(_)) {
                StepAction::Deopt
            } else {
                StepAction::Native
            }
        }
        Instruction::ReturnUndefined => StepAction::Native,
        Instruction::GetGlobal { dst, .. }
        | Instruction::GetGlobalOrUndefined { dst, .. }
        | Instruction::TypeOfGlobal { dst, .. }
        | Instruction::MakeFunction { dst, .. }
        | Instruction::NewObject { dst }
        | Instruction::NewArray { dst, .. }
        | Instruction::GetUpvalue { dst, .. }
        | Instruction::GetProp { dst, .. }
        | Instruction::GetElem { dst, .. }
        | Instruction::ToPropertyKey { dst, .. }
        | Instruction::Call { dst, .. }
        | Instruction::CallMethod { dst, .. } => {
            env[*dst as usize] = RegKind::Heap;
            StepAction::Native
        }
        Instruction::SetUpvalue { .. }
        | Instruction::SetProp { .. }
        | Instruction::DefineProp { .. }
        | Instruction::SetElem { .. } => StepAction::Native,
        _ => StepAction::Deopt,
    }
}

fn join_env_into(acc: &mut [RegKind], other: &[RegKind]) {
    for (slot, kind) in acc.iter_mut().zip(other) {
        *slot = join(*slot, *kind);
    }
}

/// Reads and writes of one instruction for backward liveness. `uses` are
/// registers whose current value the instruction may observe; `defs` are
/// registers it overwrites. Instructions outside the native set fall back to
/// "every operand is a use" (conservative: they are deopt points, so extra
/// liveness only ever keeps a join sound, never misses one).
fn instruction_uses_defs(
    instruction: &Instruction,
    uses: &mut Vec<Register>,
    defs: &mut Vec<Register>,
) {
    uses.clear();
    defs.clear();
    match instruction {
        Instruction::Const { dst, .. } => defs.push(*dst),
        Instruction::LoadReg { dst, slot } => {
            uses.push(*slot);
            defs.push(*dst);
        }
        Instruction::StoreReg { slot, src } => {
            uses.push(*src);
            defs.push(*slot);
        }
        Instruction::InitReg { slot, src } => {
            uses.push(*src);
            defs.push(*slot);
        }
        Instruction::Move { dst, src } => {
            uses.push(*src);
            defs.push(*dst);
        }
        Instruction::Binary { dst, lhs, rhs, .. } => {
            uses.push(*lhs);
            uses.push(*rhs);
            defs.push(*dst);
        }
        Instruction::Unary { dst, src, .. } => {
            uses.push(*src);
            defs.push(*dst);
        }
        Instruction::Jump { .. } => {}
        Instruction::JumpIfFalse { condition, .. } | Instruction::JumpIfTrue { condition, .. } => {
            uses.push(*condition);
        }
        Instruction::Call {
            dst,
            function,
            args,
        } => {
            uses.push(*function);
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::CallMethod {
            dst,
            function,
            this,
            args,
        } => {
            uses.push(*function);
            uses.push(*this);
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::Return { src } => uses.push(*src),
        Instruction::Pop { src } => defs.push(*src),
        Instruction::MakeFunction { dst, .. } => defs.push(*dst),
        Instruction::GetGlobal { dst, .. }
        | Instruction::GetGlobalOrUndefined { dst, .. }
        | Instruction::TypeOfGlobal { dst, .. } => defs.push(*dst),
        Instruction::SetGlobal { src, .. }
        | Instruction::InitGlobal { src, .. }
        | Instruction::DefineGlobal { src, .. } => uses.push(*src),
        Instruction::LoadSelf { dst } => defs.push(*dst),
        Instruction::ReturnUndefined => {}
        Instruction::NewObject { dst } => defs.push(*dst),
        Instruction::NewArray { dst, .. } => defs.push(*dst),
        Instruction::GetProp { dst, object, .. } => {
            uses.push(*object);
            defs.push(*dst);
        }
        Instruction::SetProp { object, src, .. } | Instruction::DefineProp { object, src, .. } => {
            uses.push(*object);
            uses.push(*src);
        }
        Instruction::GetElem { dst, object, key } => {
            uses.push(*object);
            uses.push(*key);
            defs.push(*dst);
        }
        Instruction::SetElem {
            object, key, src, ..
        }
        | Instruction::DefineElem { object, key, src } => {
            uses.push(*object);
            uses.push(*key);
            uses.push(*src);
        }
        Instruction::ToPropertyKey { dst, src } => {
            uses.push(*src);
            defs.push(*dst);
        }
        Instruction::GetUpvalue { dst, .. } => defs.push(*dst),
        Instruction::SetUpvalue { src, .. } => uses.push(*src),
        Instruction::ResetLexical { slots } => defs.extend(slots.iter().copied()),
        Instruction::Throw { src } => uses.push(*src),
        Instruction::TryPush { .. } | Instruction::TryPop => {}
        Instruction::Construct { dst, callee, args } => {
            uses.push(*callee);
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::InstanceOf { dst, value, ctor } => {
            uses.push(*value);
            uses.push(*ctor);
            defs.push(*dst);
        }
        Instruction::DeleteProp { dst, object, .. } => {
            uses.push(*object);
            defs.push(*dst);
        }
        Instruction::DeleteElem {
            dst, object, key, ..
        } => {
            uses.push(*object);
            uses.push(*key);
            defs.push(*dst);
        }
        Instruction::ClassProto { dst, parent } => {
            uses.push(*parent);
            defs.push(*dst);
        }
        Instruction::ClassConstructor {
            dst, proto, parent, ..
        } => {
            uses.push(*proto);
            uses.push(*parent);
            defs.push(*dst);
        }
        Instruction::MakeMethod { dst, home, .. } => {
            uses.push(*home);
            defs.push(*dst);
        }
        Instruction::SuperCall { dst, args } => {
            uses.extend(args.iter().copied());
            defs.push(*dst);
        }
        Instruction::SuperCallRest { dst, rest } => {
            uses.push(*rest);
            defs.push(*dst);
        }
        Instruction::SuperProp { dst, .. } => defs.push(*dst),
        // Everything else (generator/async/destructuring surfaces, all deopt
        // points): every operand counts as a use, nothing counts as a def.
        _ => instruction_registers(instruction, uses),
    }
}

/// Backward may-liveness over the block graph: `live_in[b][r]` is true when
/// some path from block `b`'s entry reads register `r` before any
/// redefinition. Conservative for instructions outside the native set (every
/// operand counts as a read). A register that is **not** live at a block's
/// entry is never read before it is redefined, so its entry kind is
/// irrelevant — the merge below pins it to `Undefined` instead of letting a
/// dead `Undefined ⊔ Number` join classify the register as `Unknown`/`Heap`
/// (slot-resident) for the whole function.
fn compute_block_liveness(
    chunk: &Chunk,
    blocks: &[Block],
    successors: &[Vec<usize>],
    registers: usize,
) -> Vec<Vec<bool>> {
    let m = blocks.len();
    let mut block_use = vec![vec![false; registers]; m];
    let mut block_def = vec![vec![false; registers]; m];
    let mut uses: Vec<Register> = Vec::new();
    let mut defs: Vec<Register> = Vec::new();
    for (b, block) in blocks.iter().enumerate() {
        for pc in block.start..block.end {
            instruction_uses_defs(&chunk.instructions[pc], &mut uses, &mut defs);
            for &r in &uses {
                let r = r as usize;
                if !block_def[b][r] {
                    block_use[b][r] = true;
                }
            }
            for &r in &defs {
                block_def[b][r as usize] = true;
            }
        }
    }
    let mut live_in = vec![vec![false; registers]; m];
    let mut live_out = vec![vec![false; registers]; m];
    let mut changed = true;
    let mut rounds = 0usize;
    while changed {
        rounds += 1;
        if rounds > 100_000 {
            break;
        }
        changed = false;
        for b in (0..m).rev() {
            for &s in &successors[b] {
                if s == usize::MAX || s >= m {
                    continue;
                }
                for r in 0..registers {
                    if live_in[s][r] && !live_out[b][r] {
                        live_out[b][r] = true;
                        changed = true;
                    }
                }
            }
            for r in 0..registers {
                let new_in = block_use[b][r] || (live_out[b][r] && !block_def[b][r]);
                if new_in != live_in[b][r] {
                    live_in[b][r] = new_in;
                    changed = true;
                }
            }
        }
    }
    live_in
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
            slot_resident: vec![false; registers],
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

    let live_in = compute_block_liveness(chunk, &blocks, &control_successors, registers);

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
            let Some(mut new_in) = incoming else {
                if block_in[b].is_some() {
                    block_in[b] = None;
                    changed = true;
                }
                continue;
            };
            // Pin dead-at-entry registers to `Undefined` (see
            // `compute_block_liveness`): their kind is never observed.
            for (register, kind) in new_in.iter_mut().enumerate() {
                if !live_in[b][register] {
                    *kind = RegKind::Undefined;
                }
            }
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

    let mut slot_resident = vec![false; registers];
    for pc in 0..n {
        if !reachable[pc] {
            continue;
        }
        for (slot, kind) in env_at[pc].iter().enumerate() {
            if kind.is_slot() {
                slot_resident[slot] = true;
            }
        }
    }

    Ok(Analysis {
        env_at,
        action,
        blocks: new_blocks,
        block_of: new_block_of,
        block_env,
        slot_resident,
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
    use baojs_bytecode::{Local, UpvalueSource};

    #[test]
    fn reg_kind_join_placeholder_and_tag_code() {
        assert_eq!(join(RegKind::Number, RegKind::Number), RegKind::Number);
        assert_eq!(join(RegKind::Number, RegKind::Null), RegKind::Unknown);
        assert_eq!(join(RegKind::Number, RegKind::Heap), RegKind::Heap);
        assert_eq!(join(RegKind::StringConst(0), RegKind::Heap), RegKind::Heap);
        assert_eq!(join(RegKind::Heap, RegKind::Unknown), RegKind::Heap);
        assert_eq!(join(RegKind::TypeOfTag(3), RegKind::Number), RegKind::Heap);
        assert_eq!(
            join(RegKind::StringConst(0), RegKind::StringConst(0)),
            RegKind::StringConst(0)
        );
        assert_eq!(
            join(RegKind::StringConst(0), RegKind::StringConst(1)),
            RegKind::Heap
        );
        assert_eq!(join(RegKind::Heap, RegKind::Heap), RegKind::Heap);
        assert_eq!(join(RegKind::Unknown, RegKind::Unknown), RegKind::Unknown);
        assert!(RegKind::Undefined.placeholder().is_nan());
        assert!(RegKind::Number.placeholder().is_nan());
        assert!(RegKind::Unknown.placeholder().is_nan());
        assert_eq!(RegKind::Null.placeholder(), 0.0);
        assert_eq!(RegKind::Boolean.placeholder(), 0.0);
        assert_eq!(RegKind::TypeOfTag(3).placeholder(), 0.0);
        assert_eq!(RegKind::StringConst(0).placeholder(), 0.0);
        assert_eq!(RegKind::Heap.placeholder(), 0.0);
        assert_eq!(RegKind::Undefined.tag_code(), Some(0));
        assert_eq!(RegKind::Null.tag_code(), Some(1));
        assert_eq!(RegKind::Number.tag_code(), Some(2));
        assert_eq!(RegKind::Boolean.tag_code(), Some(3));
        assert_eq!(RegKind::Unknown.tag_code(), None);
        assert_eq!(RegKind::TypeOfTag(2).tag_code(), None);
        assert_eq!(RegKind::StringConst(1).tag_code(), None);
        assert_eq!(RegKind::Heap.tag_code(), None);
        assert!(RegKind::Undefined.is_numeric_like());
        assert!(RegKind::Null.is_numeric_like());
        assert!(RegKind::Number.is_numeric_like());
        assert!(RegKind::Boolean.is_numeric_like());
        assert!(RegKind::Undefined.is_ssa());
        assert!(RegKind::Number.is_ssa());
        assert!(!RegKind::Unknown.is_numeric_like());
        assert!(!RegKind::TypeOfTag(2).is_numeric_like());
        assert!(!RegKind::StringConst(0).is_numeric_like());
        assert!(!RegKind::Heap.is_numeric_like());
        assert!(!RegKind::Heap.is_ssa());
        assert!(!RegKind::Unknown.is_ssa());
        assert!(RegKind::StringConst(0).is_slot());
        assert!(RegKind::Heap.is_slot());
        assert!(RegKind::Unknown.is_slot());
        assert!(!RegKind::Undefined.is_slot());
        assert!(!RegKind::Null.is_slot());
        assert!(!RegKind::Number.is_slot());
        assert!(!RegKind::Boolean.is_slot());
        assert!(!RegKind::TypeOfTag(2).is_slot());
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
    fn getprop_is_native_with_heap_destination() {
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
        let analysis = analyze(&chunk).expect("getprop chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[3][2], RegKind::Heap);
        assert!(analysis.slot_resident[2]);
        assert_eq!(analysis.blocks.len(), 1);
        assert_eq!(analysis.blocks[0].end, 4);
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
    fn throw_deopt_point_is_accepted_with_slot_resident_registers() {
        let mut chunk = Chunk::default();
        chunk.registers = 3;
        chunk.constants = vec![Constant::String(vec![120])];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Throw { src: 1 },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("throw deopt point should analyze");
        assert_eq!(analysis.action[0], StepAction::Native);
        assert_eq!(analysis.action[1], StepAction::Deopt);
        assert_eq!(analysis.env_at[1][1], RegKind::StringConst(0));
        assert_eq!(analysis.slot_resident, vec![false, true, false]);
        assert_eq!(analysis.action[2], StepAction::Deopt);
        assert_eq!(analysis.block_of[2], usize::MAX);
    }

    #[test]
    fn join_of_different_numeric_like_kinds_is_slot_resident_unknown() {
        let mut chunk = Chunk::default();
        chunk.registers = 3;
        chunk.constants = vec![num(1.0), Constant::Null];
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
                dst: 2,
                constant: 0,
            },
            Instruction::Jump { target: 5 },
            Instruction::Const {
                dst: 2,
                constant: 1,
            },
            Instruction::Return { src: 2 },
        ];
        let analysis = analyze(&chunk).expect("diamond join should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[5][2], RegKind::Unknown);
        assert!(analysis.slot_resident[2]);
        assert!(!analysis.slot_resident[1]);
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
        assert!(analysis.slot_resident.iter().all(|s| !*s));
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
    fn get_global_dst_is_heap_and_slot_resident() {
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
            Instruction::Return { src: 3 },
        ];
        let analysis = analyze(&chunk).expect("getglobal chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[2][2], RegKind::TypeOfTag(3));
        assert_eq!(analysis.env_at[3][3], RegKind::Heap);
        assert!(analysis.slot_resident[3]);
        assert!(!analysis.slot_resident[2]);
    }

    #[test]
    fn string_const_slot_resident_and_add_is_heap() {
        let mut chunk = Chunk::default();
        chunk.registers = 4;
        chunk.constants = vec![Constant::String(vec![97]), Constant::String(vec![98])];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Const {
                dst: 2,
                constant: 1,
            },
            Instruction::Binary {
                dst: 3,
                op: BinaryOp::Add,
                lhs: 1,
                rhs: 2,
            },
            Instruction::Return { src: 3 },
        ];
        let analysis = analyze(&chunk).expect("string concat chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[2][1], RegKind::StringConst(0));
        assert_eq!(analysis.env_at[2][2], RegKind::StringConst(1));
        assert_eq!(analysis.env_at[3][3], RegKind::Heap);
        assert_eq!(analysis.slot_resident, vec![false, true, true, true]);
    }

    #[test]
    fn call_and_prop_instructions_are_native() {
        let mut chunk = Chunk::default();
        chunk.registers = 16;
        chunk.constants = vec![Constant::String(vec![120])];
        chunk.instructions = vec![
            Instruction::GetGlobal { dst: 0, name: 0 },
            Instruction::GetGlobalOrUndefined { dst: 1, name: 0 },
            Instruction::TypeOfGlobal { dst: 2, name: 0 },
            Instruction::MakeFunction {
                dst: 3,
                function: 0,
            },
            Instruction::NewObject { dst: 4 },
            Instruction::NewArray { dst: 5, length: 0 },
            Instruction::GetUpvalue { dst: 6, index: 0 },
            Instruction::GetProp {
                dst: 7,
                object: 4,
                name: 0,
            },
            Instruction::SetProp {
                object: 4,
                name: 0,
                src: 0,
            },
            Instruction::DefineProp {
                object: 4,
                name: 0,
                src: 0,
            },
            Instruction::GetElem {
                dst: 8,
                object: 5,
                key: 7,
            },
            Instruction::SetElem {
                object: 5,
                key: 7,
                src: 0,
            },
            Instruction::ToPropertyKey { dst: 9, src: 0 },
            Instruction::Call {
                dst: 10,
                function: 0,
                args: vec![1, 2],
            },
            Instruction::CallMethod {
                dst: 11,
                function: 0,
                this: 4,
                args: vec![],
            },
            Instruction::SetUpvalue { index: 0, src: 0 },
            Instruction::Return { src: 11 },
        ];
        let analysis = analyze(&chunk).expect("stage-B native set should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        for slot in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
            assert_eq!(analysis.env_at[15][slot], RegKind::Heap, "slot {slot}");
            assert!(analysis.slot_resident[slot], "slot {slot}");
        }
        assert!(!analysis.slot_resident[12]);
    }

    #[test]
    fn cell_local_store_is_native() {
        let mut chunk = Chunk::default();
        chunk.registers = 3;
        chunk.locals = vec![Local {
            slot: 0,
            mutable: true,
            initially_initialized: true,
            cell: true,
        }];
        chunk.constants = vec![num(1.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::StoreReg { slot: 0, src: 1 },
            Instruction::LoadReg { dst: 2, slot: 0 },
            Instruction::Return { src: 2 },
        ];
        let analysis = analyze(&chunk).expect("cell local store should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[3][2], RegKind::Heap);
        assert_eq!(analysis.slot_resident, vec![false, false, true]);
    }

    #[test]
    fn init_reg_and_reset_lexical_are_native() {
        let mut chunk = Chunk::default();
        chunk.registers = 3;
        chunk.locals = vec![Local {
            slot: 0,
            mutable: true,
            initially_initialized: false,
            cell: true,
        }];
        chunk.constants = vec![num(1.0)];
        chunk.instructions = vec![
            Instruction::ResetLexical { slots: vec![0] },
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::InitReg { slot: 0, src: 1 },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("init/reset lexical should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[1][0], RegKind::Undefined);
        assert_eq!(analysis.env_at[3][0], RegKind::Number);
        assert!(analysis.slot_resident.iter().all(|s| !*s));
    }

    #[test]
    fn getupvalue_allowed_in_structural_ok() {
        let mut chunk = Chunk::default();
        chunk.registers = 1;
        chunk.upvalues = vec![UpvalueSource::Upvalue(0)];
        chunk.instructions = vec![
            Instruction::GetUpvalue { dst: 0, index: 0 },
            Instruction::Return { src: 0 },
        ];
        assert_eq!(structural_ok(&chunk), Ok(()));
        let analysis = analyze(&chunk).expect("getupvalue chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[1][0], RegKind::Heap);
        assert!(analysis.slot_resident[0]);
    }

    #[test]
    fn typeof_tag_return_deopts_and_slot_binary_taints_to_heap() {
        let mut chunk = Chunk::default();
        chunk.registers = 6;
        chunk.constants = vec![num(1.0), Constant::String(vec![97])];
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
            Instruction::Return { src: 2 },
        ];
        let analysis = analyze(&chunk).expect("typeof return chunk should analyze");
        assert_eq!(analysis.action[0], StepAction::Native);
        assert_eq!(analysis.action[1], StepAction::Native);
        assert_eq!(analysis.action[2], StepAction::Deopt);
        assert_eq!(analysis.env_at[2][2], RegKind::TypeOfTag(3));
        assert!(analysis.slot_resident.iter().all(|s| !*s));

        let mut mixed = Chunk::default();
        mixed.registers = 4;
        mixed.constants = vec![num(1.0), Constant::String(vec![97])];
        mixed.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Const {
                dst: 2,
                constant: 1,
            },
            Instruction::Binary {
                dst: 3,
                op: BinaryOp::Add,
                lhs: 1,
                rhs: 2,
            },
            Instruction::Return { src: 3 },
        ];
        let analysis = analyze(&mixed).expect("mixed add chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[2][1], RegKind::Number);
        assert_eq!(analysis.env_at[2][2], RegKind::StringConst(1));
        assert_eq!(analysis.env_at[3][3], RegKind::Heap);
        assert_eq!(analysis.slot_resident, vec![false, false, true, true]);
    }

    #[test]
    fn slot_unary_results_are_heap_and_typeof_tag_unary_shapes() {
        let mut chunk = Chunk::default();
        chunk.registers = 10;
        chunk.constants = vec![Constant::String(vec![97]), num(1.0)];
        chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Unary {
                dst: 2,
                op: UnaryOp::Not,
                src: 1,
            },
            Instruction::Unary {
                dst: 3,
                op: UnaryOp::Plus,
                src: 1,
            },
            Instruction::Unary {
                dst: 4,
                op: UnaryOp::TypeOf,
                src: 1,
            },
            Instruction::Const {
                dst: 5,
                constant: 1,
            },
            Instruction::Unary {
                dst: 6,
                op: UnaryOp::TypeOf,
                src: 5,
            },
            Instruction::Unary {
                dst: 7,
                op: UnaryOp::Void,
                src: 6,
            },
            Instruction::Unary {
                dst: 8,
                op: UnaryOp::Not,
                src: 6,
            },
            Instruction::Unary {
                dst: 9,
                op: UnaryOp::TypeOf,
                src: 6,
            },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("unary chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[2][2], RegKind::Boolean);
        assert_eq!(analysis.env_at[3][3], RegKind::Heap);
        assert_eq!(analysis.env_at[4][4], RegKind::Heap);
        assert_eq!(analysis.env_at[6][6], RegKind::TypeOfTag(3));
        assert_eq!(analysis.env_at[7][7], RegKind::Undefined);
        assert_eq!(analysis.env_at[8][8], RegKind::Boolean);
        assert_eq!(analysis.env_at[9][9], RegKind::Heap);
        assert!(!analysis.slot_resident[6]);
        assert!(analysis.slot_resident[1]);
    }

    #[test]
    fn typeof_tag_arithmetic_unary_deopts_while_not_and_typeof_are_native() {
        let mut chunk = Chunk::default();
        chunk.registers = 5;
        chunk.constants = vec![num(1.0)];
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
            Instruction::Unary {
                dst: 3,
                op: UnaryOp::Plus,
                src: 2,
            },
            Instruction::ReturnUndefined,
        ];
        let analysis = analyze(&chunk).expect("typeof tag unary chunk should analyze");
        assert_eq!(analysis.action[0], StepAction::Native);
        assert_eq!(analysis.action[1], StepAction::Native);
        assert_eq!(analysis.action[2], StepAction::Deopt);
        assert_eq!(analysis.env_at[2][2], RegKind::TypeOfTag(3));
        assert_eq!(analysis.action[3], StepAction::Deopt);

        let mut not_chunk = Chunk::default();
        not_chunk.registers = 4;
        not_chunk.constants = vec![num(1.0)];
        not_chunk.instructions = vec![
            Instruction::Const {
                dst: 1,
                constant: 0,
            },
            Instruction::Unary {
                dst: 2,
                op: UnaryOp::TypeOf,
                src: 1,
            },
            Instruction::Unary {
                dst: 3,
                op: UnaryOp::Not,
                src: 2,
            },
            Instruction::Return { src: 3 },
        ];
        let analysis = analyze(&not_chunk).expect("typeof tag not chunk should analyze");
        assert!(analysis.action.iter().all(|a| *a == StepAction::Native));
        assert_eq!(analysis.env_at[3][3], RegKind::Boolean);
    }
}
