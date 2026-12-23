# Cranelift 选型评估（baojs REQ-BAOJS-011 JIT/tiering）

- 任务：REQ-BAOJS-011 / PRD-REQ-BAOJS-011 Cranelift JIT/tiering — JIT 接入前的版本钉定与可行性事实调研
- 产出：`/home/putao/code/rust/baojs/docs/cranelift-evaluation.md`（单文件，只读调研）
- 日期：2026-12-13
- 调研方式：crates.io REST API（`/api/v1/crates/{name}` 与 `/versions`，2026-12-13 实测）+ tarball 解包源码对照（cranelift-codegen/0.130.2、cranelift-jit/0.130.2、cranelift-frontend/0.130.2、cranelift-object/0.130.2、cranelift-module/0.130.2、cranelift-codegen-meta/0.130.2、cranelift-native/0.130.2、cranelift-umbrella/0.130.2、object/0.38.1）+ baojs/bao 仓文件读取 + farm 容器探针（只读，未运行 `cargo build/test/check/clippy/bench`）

---

## 1. 执行摘要

**推荐结论：以 `=0.130.2` 精确 pin 整个 Cranelift 家族（cranelift / cranelift-codegen / cranelift-frontend / cranelift-module / cranelift-object / cranelift-jit / cranelift-native / cranelift-control / cranelift-entity / cranelift-bforest / cranelift-bitset / cranelift-assembler-x64 / cranelift-codegen-shared），MSRV 1.91.0 与 baojs workspace 声明的 `rust-version = "1.91"` 完全一致；cranelift-codegen 0.130.2 发布于 2026-04-30，Apache-2.0 WITH LLVM-exception，非 yanked。**

关键事实（来源：crates.io REST API，2026-12-13）：

- **版本集合**：cranelift 全家族发布节奏 ~1 月 1 个 minor（0.129.x → 0.138.x），每个 minor 升 MSRV 1 个版本；cranelift 0.130.2 是 **MSRV ≤ 1.91 的最高 stable**；0.131.0 已要求 Rust 1.92，0.138.1 要求 1.97，0.139.0-rc.1 要求 1.98。
- **GC 契约兼容**：baojs GC v1 是 trial-deletion mark-sweep over `Rc` graph；trial deletion 用 `external = strong - internal`，**任何 JIT 帧里持有一个 genuine `Rc` clone 都自动算作 external root**——因此 JIT 不需要 stack map 即可保证 GC soundness，前提：JIT-land 的值必须是真正的 Rc clone（refcount +1/-1），不得 bit-copy `Value` 而不更新 refcount；所有堆 mutation 必须经 runtime helper（write barrier `note_value`/`note_edge`）。
- **Deopt 框架不是 Cranelift 内建能力**：cranelift-codegen/jit/frontend/object 源码中 `deopt`/`deoptimization` 字面零命中（语义检索 0）；Cranelift 提供的原语只有：safepoint = 所有非尾调用（`Opcode::is_safepoint = is_call && !is_return`）、user-defined stack maps（`declare_var_needs_stack_map` / `declare_value_needs_stack_map` + `DataFlowGraph::append_user_stack_map_entry`）、`Context::compiled_code()`/`buffer.user_stack_maps()`、`try_call` + `ExceptionTable`、`CompiledCode::create_unwind_info`。deopt 机制必须 baojs 自建。
- **JITModule 不暴露 user stack maps**：cranelift-jit 0.130.2 源码中 `user_stack_maps` 字面零引用；`define_function_with_control_plane` 只取 `code_buffer()`/`relocs()`/（可选）wasmtime exception data，丢弃 `buffer.user_stack_maps()`。要拿 stack map 必须走 `Context::compile` → `ctx.compiled_code().buffer.user_stack_maps()`，再 `JITModule::define_function_bytes`（`ModuleReloc::from_mach_reloc` 是 pub，verified）。

**需要 Commander 裁决的偏差**：

1. **MSRV 策略**：baojs workspace `rust-version = "1.91"`（声明）vs 实际 toolchain nightly 1.99/1.102。若允许 MSRV 提到 1.97，可 pin `=0.138.1`（2026-12-04 最新 stable）；若保持 1.91，则只能 0.130.2。SPEC REQ-BAOJS-011 未约束版本，但 REQ-BAOJS-007 的 precedent 用 MSRV ≤ 1.91 作为 bar。
2. **Deopt 设计**：基于寄存器数组-in-frame（最低成本，Tier-1 可行）vs 基于 stack map 的精确 deopt（需 JIT codegen 改动 + JITModule 旁路）。
3. **Object-file 路径**：JIT-only 是否够用？cranelift-object 0.130.2 支持 ELF/COFF/Mach-O，但 **不 emit stack maps**（verified: object backend source 无 `user_stack_maps` 引用）；只有 JIT path 能读取 stack maps。

---

## 2. 工具链与 MSRV 兼容性

| 项目 | 值 | 来源 |
|---|---|---|
| baojs `Cargo.toml` workspace `rust-version` | `1.91` | `/home/putao/code/rust/baojs/Cargo.toml` L8 |
| baojs `edition` | `2024` | 同上 L7 |
| baojs `resolver` | `3` | 同上 L3（edition 2024 默认；MSRV-aware version selection） |
| baojs `rust-toolchain.toml` | **不存在**（finding，与 icu4x-evaluation 一致） | 仓内 `find` |
| 本机 rustc | `1.102.0-nightly (c7d5ba59d 2026-11-20)` | `rustc --version`（2026-12-13） |
| farm 工具链 | `nightly-2026-07-20` → `rustc 1.99.0-nightly (9f36de775 2026-07-19)` | farm compose `RUSTUP_TOOLCHAIN` + probe |
| Cranelift 0.130.2 `rust_version` | `1.91.0` | crates.io version entry |
| Cranelift 0.130.2 `edition` | `2024` | normalized Cargo.toml |
| Cranelift 0.130.2 `license` | `Apache-2.0 WITH LLVM-exception` | version entry |
| Cranelift 0.130.2 `yanked` | `false` | version entry |
| 兼容判定 | ✅ `1.91.0 ≤ 1.91 ≤ 1.99/1.102` | — |

结论：MSRV 完全兼容，无需降级工具链。但 0.130.2 是 MSRV ≤ 1.91 的最高稳定线，0.131.x 开始要求 1.92+，与 declared MSRV 1.91 不可兼得。

---

## 3. 版本集合与精确 pin 候选（crates.io 实测，2026-12-13）

### 3.1 Cranelift 版本阶梯（cranelift-codegen，每条 minor 线的 MSRV）

| 系列 | MSRV | 发布日期（0.x.0） | 备注 |
|---|---|---|---|
| 0.129.x | 1.91.0 | 2026-02-24 | MSRV 与 0.130 相同 |
| **0.130.x** | **1.91.0** | 2026-03-20 | **=0.130.2 是 1.91-compatible 的最高 stable** |
| 0.131.x | 1.92.0 | 2026-04-20 | 起步 MSRV 升级 |
| 0.132.x | 1.93.0 | 2026-05-21 | |
| 0.133.x / 0.134.x | 1.94.0 | 2026-06-22 / 2026-07-20 | |
| 0.135.x | 1.95.0 | 2026-08-20 | |
| 0.136.x | 1.96.0 | 2026-09-21 | |
| 0.137.x / 0.138.x | 1.97.0 | 2026-10-20 / 2026-11-20 | 0.138.1 = 最新 stable（2026-12-04） |
| 0.139.0-rc.1 | 1.98.0 | 2026-12-05 | prerelease，不 pin |

### 3.2 全家族 0.130.2 的版本/MSRV/license 一致性（全部 verified）

| crate | 0.130.2 MSRV | license | yanked |
|---|---|---|---|
| `cranelift` (umbrella) | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-codegen` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-frontend` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-module` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-object` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-jit` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-native` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-control` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-entity` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-bforest` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-bitset` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-assembler-x64` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-codegen-shared` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-codegen-meta` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-isle` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-srcgen` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |
| `cranelift-interpreter` | 1.91.0 | Apache-2.0 WITH LLVM-exception | false |

Pin 候选：

- **`=0.130.2`（推荐，MSRV-exact）**：全家族 0.130.2，MSRV 1.91.0 == baojs `rust-version = "1.91"`；cranelift-codegen 有 296 个版本（292 stable non-yanked），0.130.2 于 2026-04-30 发布。
- **`=0.138.1`（latest stable）**：MSRV 1.97.0，要求把 workspace `rust-version` 提到 1.97（SPEC 无约束，但与 REQ-BAOJS-007 的 MSRV ≤ 1.91 precedent 不一致）。
- **禁止**：`0.139.0-rc.1`（prerelease，MSRV 1.98）—— SPEC REQ-BAOJS-011 要求"Cranelift 版本经专研确认"，prerelease 不应作为契约 pin。

**Cranelift 全家族 lockstep**：所有 cranelift-* crate 必须同一版本（intra-deps 全部 `^0.130.2` / `=0.130.2` exact），混用 minor 会触发 semver 不兼容。Umbrella `cranelift` 0.130.2 features：`core`/`default (=std+frontend)`/`frontend`/`interpreter`/`jit`/`module`/`native`/`object`/`std`。建议 baojs 直接依赖 per-crate（控制 feature unification）而非 umbrella。

---

## 4. 依赖图与版本对齐（0.130.2）

### 4.1 直接依赖（JIT 路径）

| crate | 版本要求 | 实际 lock 目标 | 用途 |
|---|---|---|---|
| `cranelift-codegen` | `^0.130.2` | `0.130.2` | 核心 codegen |
| `cranelift-frontend` | `^0.130.2` | `0.130.2` | FunctionBuilder SSA 入口 |
| `cranelift-jit` | `^0.130.2` | `0.130.2` | in-memory JIT |
| `cranelift-module` | `^0.130.2` | `0.130.2` | Module/Linkage/FuncId/DataId trait |
| `cranelift-native` | `^0.130.2` | `0.130.2` | host ISA auto-detect |
| `cranelift-control` | `^0.130.2` | `0.130.2` | control plane |
| `cranelift-entity` | `^0.130.2` | `0.130.2` | entity maps |
| `cranelift-object` (可选) | `^0.130.2` | `0.130.2` | AOT object emission |
| `regalloc2` | `^0.15.0` | `0.15.4`（latest stable） | 寄存器分配 |
| `target-lexicon` | `^0.13.0` | `0.13.6` | triple/ABI |

### 4.2 codegen 0.130.2 的内层依赖（verified from Cargo.toml）

- `bumpalo ^3.20.0`（3.20.4, rv 1.71.1; 3.20.0 yanked → 解析到 3.20.4）
- `cranelift-assembler-x64 ^0.130.2`（build-dep `cranelift-assembler-x64-meta ^0.130.2`）
- `cranelift-bforest ^0.130.2`
- `cranelift-bitset ^0.130.2`
- `cranelift-codegen-shared ^0.130.2`（无内层依赖）
- `cranelift-control ^0.130.2`
- `cranelift-entity ^0.130.2`
- `hashbrown ^0.16`（features `default-hasher`）
- `libm ^0.2.16`
- `log ^0.4.28`（default-features=false）
- `regalloc2 ^0.15.0`（features `checker`）
- `rustc-hash ^2.1.1`
- `smallvec ^1.15.1`（features `union`）
- `wasmtime-internal-core =43.0.2`（exact pin; rv 1.91.0; Apache-2.0 WITH LLVM-exception）
- `pulley-interpreter =43.0.2`（optional，pulley feature）
- `gimli ^0.33.0`（unwind feature default on; rv 1.88）
- `object 0.38.1`（仅 cranelift-object path；features read_core/elf/write/std；`write` aggregate = coff/elf/macho/pe/xcoff）

### 4.3 JIT 0.130.2 的内层依赖

- `cranelift-codegen ^0.130.2` features `std`,`unwind`
- `cranelift-control ^0.130.2`
- `cranelift-entity ^0.130.2`
- `cranelift-module ^0.130.2`
- `cranelift-native ^0.130.2`
- `libc ^0.2.177`
- `log ^0.4.28`
- `region ^3.0.2`（deps: bitflags, libc, mach2 (macOS), windows-sys (Windows)）
- `target-lexicon ^0.13.0`
- `wasmtime-internal-jit-icache-coherence =43.0.2`（exact pin; rv 1.91.0）
- `windows-sys ^0.61.2`（`cfg(windows)`：Win32_Foundation / LibraryLoader / Memory）
- 可选：`memmap2 ^0.2.1`（selinux-fix feature），`wasmtime-internal-unwinder =43.0.2`（wasmtime-unwinder feature）

### 4.4 纯 Rust 核验

- cranelift-codegen build.rs 仅使用 `cranelift-codegen-meta` + `cranelift-isle`（pure Rust codegen，无 cc/cmake/bindgen/pkg-config，grep `cc::`/`cmake`/`bindgen`/`pkg-config` 全部 false）。
- 无 C 编译步骤；所有系统调用走 libc/region/windows-sys（Rust FFI 绑定，编译时无 C 源）。
- 与 baojs "pure Rust 化"方向一致；唯一原生 syscall 是 JIT 内存保护（mmap/mprotect/VirtualAlloc）——不可绕过。

### 4.5 与 bao 主仓的一致性（verified）

- bao 主仓 `Cargo.lock` 中 `cranelift` 命中数 = 0（`grep -c -i cranelift` = 0）；`Cargo.toml` / `src/*/Cargo.toml` 无 cranelift 依赖。→ **无版本对齐约束**。
- bao 主仓 lock 中相关共享 crate：`object 0.37.3`、`target-lexicon 0.13.5`、`hashbrown 0.12.3/0.14.5/0.15.5/0.17.1`、`memmap2 0.9.12`、`libc 0.2.186`、`anyhow 1.0.105`、`log 0.4.33`、`smallvec 1.15.1`、`bumpalo 3.20.3`、`rustc-hash 2.1.2`、`libm 0.2.16`。
- baojs 是独立 workspace（独立 Cargo.lock），当前 lock 含 `hashbrown 0.17.2`、`libm 0.2.16`、`smallvec 1.16.6`、`icu 2.4.0`。加入 cranelift 0.130.2 时：hashbrown ^0.16 会新增 0.16.1 与现有 0.17.2 并存（Cargo 允许多 semver-incompatible 版本）；target-lexicon ^0.13 与 0.13.5/0.13.6 兼容；smallvec ^1.15.1 与 1.16.6 兼容；libm ^0.2.16 精确匹配。
- 若未来 baojs 并入 bao 主仓（P5 servo 集成，宪法级单独裁决）：object 0.38.1 vs bao 的 0.37.3 两版本并存；target-lexicon 统一 0.13.6；hashbrown 新增 0.16 入口。Cargo 允许，但 lock 体积增长——登记为风险。

### 4.6 离线/缓存事实（verified）

- 本机 cargo cache：含 cranelift 0.106.2/0.110.x/0.116.1/0.121.1/0.123.14/0.128.1/0.135.8/0.136.7 等，**但无 0.130.2**（jit 仅 0.136.7）。
- farm 容器 cache（`/usr/local/cargo/registry/cache`）：`cranelift-*.crate` 计数 = **0**（probe verified）。
- farm 容器网络：`curl https://static.crates.io/...` → HTTP 200（probe verified）—— 首次构建可从 crates.io 拉取。
- farm 工具链：`rustc 1.99.0-nightly (9f36de775 2026-07-19)` ≥ 1.91，可编译 0.130.2；MSRV 1.91.0 与之兼容。

---

## 5. 目标 triple 支持矩阵

Cranelift 0.130.2 README（v43.0.2）："Cranelift has four backends: x86-64, aarch64 (aka ARM64), s390x (aka IBM Z) and riscv64." + pulley（`pulley` feature，portable interpreter backend）。

| ISA | OS 支持 | 调用约定 | JIT (cranelift-jit) | Object (cranelift-object) |
|---|---|---|---|---|
| x86-64 | Linux/macOS/Windows | System V AMD64 + Windows x64 fastcall | ✅ host | ELF / COFF (PE) / Mach-O |
| aarch64 | Linux + macOS (Apple Silicon) | standard Linux + AppleAarch64 (PAC: sign_return_address on macOS) | ✅ host（含 aarch64 BTI branch protection） | ELF / Mach-O |
| s390x | Linux | System V | ✅ host | ELF |
| riscv64 | Linux | System V | ✅ host（cfg(target_arch=riscv64, target_os=linux)） | ELF |
| pulley | portable | pulley | ✅（portable bytecode） | n/a |

关键事实：

- **JIT 是 host-only**：`JITBuilder::new` → `cranelift_native::builder()` → `isa::lookup(Triple::host())`，host 不支持时 panic（`"host machine is not supported"`）；`JITModule::new` assert `!is_pic`。
- **Cross-compile 只能走 Object 路径**：cranelift-codegen 是 cross-compiler，`isa::lookup(triple)` 可为任意目标生成代码，但需要开启对应 feature（`x86`/`arm64`/`s390x`/`riscv64` 或 `all-native-arch`/`all-arch`）；默认 `host-arch` 只编译 host ISA。
- **Object backend 格式映射**（verified in cranelift-object 0.130.2 `ObjectBuilder::new`）：`BinaryFormat::Elf → Elf`、`Coff → Coff`、`Macho → MachO`、`Wasm → Err("binary format wasm is unsupported")`。Object crate 0.38.1 `write` feature = write_std + coff + elf + macho + pe + xcoff — 所有三平台格式可写。
- **Windows JIT 路径**：`windows-sys 0.61.2` 提供 VirtualAlloc (MEM_COMMIT|MEM_RESERVE, PAGE_READWRITE) + GetProcAddress(ucrtbase.dll)；icache 清理走 wasmtime-internal-jit-icache-coherence；无 `RtlAddFunctionTable` 调用（verified：jit source 无 `RtlAddFunctionTable`/`FunctionTable`）。
- **macOS JIT**：region crate 走 mprotect；hardened runtime 下需要 `com.apple.security.cs.allow-jit` entitlement（未在本任务实测，登记为风险）。
- **JIT 内存**：`SystemMemoryProvider` 默认 leak-on-Drop 保证 fn 指针有效；`free_memory` 是 unsafe 全模块释放；`ArenaMemoryProvider` 提供 contiguous stable-address region。

---

## 6. Object-file 生成路径与 baojs Program 对应面

### 6.1 baojs 字节码形态（verified：BYTECODE.md + bytecode/src/lib.rs）

- `Program { functions: Vec<Chunk> }`，function 0 = script entry。
- `Chunk`：`instructions: Vec<Instruction>`（register machine，无 operand stack）、`constants: Vec<Constant>`（Number/UTF-16 String/Boolean/Null/Undefined/BigInt limbs）、`lines`、`registers: u32`、`locals: Vec<Local>`、`parameters`、`strict`、`handlers: Vec<Handler>`（try regions）、`upvalues`、`arguments_slot`、`parameter_map`、`self_capture`、`generator_state_slot`。
- 52 opcodes（Const 0 → GeneratorCreate 51），含 Call/CallMethod/Construct/InstanceOf/LoadThis/NewObject/NewArray/GetProp/SetProp/GetElem/SetElem/GetGlobal/.../TryPush/TryPop/Throw/Yield/MakeFunction/GetUpvalue/SetUpvalue/FreshCell 等。
- Jump targets 是绝对 instruction indices，不是 byte offsets。

### 6.2 JIT 编译形态（baojs → CLIF）

| baojs | Cranelift 0.130.2 | 备注 |
|---|---|---|
| `Program.functions[i]` (Chunk) | 一个 `Context` / `Function` / `FuncId` | function 0 = script entry |
| 每个 Chunk 的 `registers` 计数 | N 个 `FunctionBuilder::declare_var(ty)` → SSA Var | 1:1 寄存器映射 |
| Const { dst, constant } | `bcx.ins().iconst`/f64const 或 runtime helper | BigInt/String 走 helper |
| Binary/Unary | inline f64 fast path + helper fallback | Number-only fast path |
| Jump / JumpIfFalse / JumpIfTrue | `bcx.ins().jump` / `brif` + Block | block params for args |
| Call { dst, function, args } | `module.declare_function` + `bcx.ins().call` 到 `rt_call` helper | function 是 Value register → helper 解析 |
| CallMethod / Construct / InstanceOf | runtime helper calls | 全部走 host |
| GetProp / SetProp / GetElem / SetElem | runtime helper calls | 保证 write barrier |
| GetGlobal / SetGlobal / InitGlobal | runtime helper calls | |
| NewObject / NewArray | runtime helper calls（allocation = GC trigger point） | |
| MakeFunction | runtime helper calls | |
| TryPush / TryPop / Throw | runtime helper calls（Throw 必经 interpreter 异常处理） | 0.130 有 try_call + ExceptionTable，但 Cranelift "does not implement an unwinder" |
| Yield / generator frames | bail to interpreter（不编译 generator chunk，或在 Yield 处 deopt） | |
| Upvalue / cell reads | runtime helper calls | |
| constants String (Vec<u16>) | runtime helper `rt_make_string` | |

### 6.3 AOT / Object-file 路径

- `ObjectBuilder::new(isa, name, libcall_names)` → `ObjectModule::new(builder)` → `module.define_function(...)` → `module.finalize_definitions()` → `module.finish() -> ObjectProduct` → `ObjectProduct::emit() -> Result<Vec<u8>, object::write::Error>`。
- 输出格式由 `isa.triple().binary_format` 决定：Elf/Coff (PE)/MachO；Wasm 显式拒绝（`Err("binary format wasm is unsupported")`）。
- **Object 路径不支持 stack maps emission**（verified：cranelift-object 0.130.2 源码中 `user_stack_maps` 字面 0 命中；`ObjectProduct` 仅有 `object/functions/data_objects`）—— 因此 GC stack maps 只能走 JIT 路径（且需 workaround，见 §8）。
- AOT 路径的用途：离线编译热点函数到 native .o、调试/符号化、跨 target 工具链。Tier-1 JIT 主路径用 JITModule（in-memory）。

---

## 7. Deopt framework 可行性

### 7.1 Cranelift 0.130.2 的 deopt 原语（verified）

- **Safepoint**：`Opcode::is_safepoint() = is_call() && !is_return()` —— **所有非尾调用**都是 safepoint；非调用指令不能是 safepoint。
- **User stack maps**：`ir::user_stack_maps` 模块（verified 存在）：
  - `FunctionBuilder::declare_var_needs_stack_map(var)` / `declare_value_needs_stack_map(val)`：在每次 safepoint 之前 spill 值到 stack，safepoint 之后 reload；注释明确："Cranelift will not insert spills and record these stack map entries automatically"——frontend 层负责 insert。
  - `DataFlowGraph::append_user_stack_map_entry(inst, entry)`：panics if inst is not a safepoint。
  - `UserStackMapEntry { ty: ir::Type, slot: ir::StackSlot, offset: u32 }`；`UserStackMap::entries() -> impl Iterator<Item = (ir::Type, u32)>`（offset 从 SP）；`ty.bytes() <= 16` assert。
  - `MachBufferFinalized::user_stack_maps() -> &[(CodeOffset, u32, ir::UserStackMap)]` / `take_user_stack_maps()`.
- **JITModule 不暴露 stack maps**：cranelift-jit 0.130.2 源码中 `user_stack_maps` 字面 0 命中；`define_function_with_control_plane` 只取 `code_buffer()`/`relocs()`/（可选）wasmtime exception data，丢弃 stack maps。workaround：`Context::compile(isa, ctrl)` → 读 `ctx.compiled_code().unwrap().buffer.user_stack_maps()` → `ModuleReloc::from_mach_reloc(reloc, &ctx.func, id)`（pub，verified module.rs:40-67）→ `JITModule::define_function_bytes(id, align, bytes, relocs)`。或实现自定义 Module backend。
- **Exception handling**：`ir::exception_table`（ExceptionTableData/ExceptionTableItem with Tag/Default/Context）、`try_call`/`try_call_indirect` opcodes（meta instructions.rs:317-378）、`get_exception_handler_address` opcode（meta:1408）；`CompiledCode::create_unwind_info(isa) -> Option<UnwindInfo>`（SystemV CIE/FDE / Windows x64 / Windows arm64）。**"Cranelift itself does not implement an unwinder; ... meaning of the tags is ultimately up to the embedder"**（exception_table.rs:121-124）。cranelift-jit 的 `wasmtime-unwinder` feature 包装 exception tables，但 baojs 不需要 Wasm EH。
- **Traps**：`MachTrap { offset: CodeOffset, code: TrapCode }` 表；但 cranelift-jit 不安装 signal handler（无 `RtlAddFunctionTable`/signal handler），trap 会 SIGILL/SIGSEGV。JS 语义应避免 trap-based throws，用 helper return code。
- **Value labels / debug info**：`CompiledCode.value_labels_ranges: ValueLabelsRanges`（`HashMap<ValueLabel, Vec<ValueLocRange>>`）—— maps CLIF Values to registers/stack slots at code offsets; usable as a deopt resume-point map if Cranelift is asked to compute it.
- **`deopt`/`deoptimization` 字面**：cranelift-codegen 0.130.2 / cranelift-jit 0.130.2 / cranelift-frontend 0.130.2 / cranelift-object 0.130.2 全部零命中（verified semantic search）—— **Cranelift 没有内建 deopt/OSR 框架**。

### 7.2 baojs deopt 设计输入（基于 verified primitives）

baojs 字节码是 register machine（`Frame.registers: Vec<Value>`，pc 为绝对 instruction index），interpreter 帧状态已 materialized。Tiering 设计：

1. **Tier 0**：interpreter（已有）。
2. **Tier 1**：Cranelift baseline JIT，编译粒度 = 每个 `Chunk` 一个 CLIF function；entry = function 0 (script)。
3. **Hotness 计数**：interpreter 在 Jump/loop backedge 处递增 per-Chunk counter；达到阈值 → 编译（编译可离线/异步，但 Cranelift 编译 ~100ms-1s，应在后台线程）。
4. **Deopt 机制**：Cranelift 无 deopt intrinsic，必须自建：
   - **Option A（推荐 Tier-1）**：保持寄存器数组在内存（shadow frame），JIT 只 unbox 数字临时；所有 heap/op 走 runtime helper 调用（safepoint）；deopt = helper 返回 status code → JIT 分支到 exit stub → 写回 pc → 返回 interpreter loop。寄存器已在内存，**无需 stack map**即可恢复。
   - **Option B（精确 deopt）**：`declare_var_needs_stack_map` + `buffer.user_stack_maps()` (CodeOffset → UserStackMap entries) + 自建 side table 映射 CodeOffset → bytecode pc / register layout；从 `ctx.compiled_code()` 读取 stack maps，`define_function_bytes` 路径。代价高但支持 register-in-machine-registers。
   - **Option C（OSR 入口）**：Tier-up 仅在 function entry（不 OSR 进 loop 中间）；Tier-down 在 helper-call safepoints。OSR 中间入口延后（Cranelift 无 OSR helper）。
5. **Exceptions**：Throw/TryPush/TryPop 通过 runtime helper 调用 interpreter 异常处理（handler stack），不在 JIT 内 inline；helper 返回 sentinel → deopt。`try_call`/`ExceptionTable` 可作为 alternative 但 Cranelift 不实现 unwinder，JS 语义复杂度高，不建议。
6. **Generators**：Yield → bail to interpreter（generator chunk 不编译，或在 Yield 处 deopt）。

结论：**deopt framework 可行，但不是 Cranelift 提供的——是 baojs 自建 machinery on top of safepoints + (optional) user stack maps。** Tier-1 baseline JIT（Option A）可行且与现有 GC 兼容；Tier-2 优化（register-in-machine-regs + stack maps + OSR）是后续波次。

---

## 8. GC 契约兼容性（baojs GC v1 trial-deletion）

### 8.1 baojs GC v1 形态（verified）

- **代结构**：young/old；`PROMOTE_AGE = 2`；`LARGE_OBJECT_THRESHOLD = 4096`（数组直接老代）；minor/major collection。
- **回收**：trial deletion —— 对每个 tracked node 计数 collected-generation 内部强边 `internal`，与 `Rc::strong_count` 比较：`external = strong - internal`；positive external → root；unreachable（含 cycle）被扫。
- **根集合**：explicit `GcRoot::enumerate_roots`（Vm：frame registers/cells/upvalues/self cell/value/this/arguments/constructing/deferred call/realm globals & 3 prototypes）+ implicit external strong refs。
- **写屏障**：`note_edge`/`note_value`/`note_cell` 记录 mutation；old→young 推入 remembered set；minor collection 从 remembered set seed。
- **句柄**：`GcHandle { index: u32, generation: u32 }`（Copy）；registry slot generation bump on recycle；`is_live()` 检查 slot + generation + strong_count > 0。
- **单线程**：`thread_local! HEAP: RefCell<Heap>`；GC 在 `Vm::maybe_collect_garbage`（allocation sites）触发。

### 8.2 JIT 兼容性分析

**(a) Root 语义**：trial deletion 把 "external strong ref" 当作 root。JIT 帧里持有的 genuine `Rc` clone（`Value` 内的 `Rc<RefCell<JsObject>>` 等） increments strong count → external > 0 → root。**因此 JIT 帧持有的 owned `Value` 自动被 GC 识别为 root，无需 stack map 注册**——这是 GC v1 对 JIT 最友好的特性。

**(b) 危险方向**：JIT 代码不得 (i) bit-copy `Value`（含 Rc 指针）而不更新 refcount —— 否则 strong count 不反映真实 live 数，trial deletion 可能 free 仍被 JIT 持有的 node（UAF）；(ii) 持有 bare `GcHandle` 作为 root —— GcHandle 是 Weak-based，不 keep alive；(iii) 直接写对象属性表绕过 helper —— write barrier（note_edge/note_value）不触发，minor collection remembered set 缺失 old→young 边（trial deletion 的 external-count 兜底仍能避免 false-free，但 remembered-set 精度退化 → 性能）。

**(c) GC 触发点**：`maybe_collect_garbage` 在 VM allocation sites 调用；JIT 调用的 runtime helper（NewObject/NewArray/MakeFunction/Const BigInt/String 等）内部触发。这些 helper 调用 = Cranelift safepoint（non-tail call）—— GC 只发生在 safepoint，与 Cranelift 的 safepoint 模型一致。

**(d) Value 表示**：`Value` 是 9 变体 Rust enum（Undefined/Null/Boolean/Number/BigInt/Rc/ String(Rc<[u16]>) / Object(Rc<RefCell<JsObject>>) / WeakObject(Weak) / Function(Rc<JsFunction>)），最大变体含 fat pointer；exact size 未测量（未编译），但 > 16 字节。Cranelift user stack map entry 要求 `ty.bytes() <= 16`（`declare_var_needs_stack_map` assert）。**单个 Value 变量不能作为 stack-map var**——需拆成两个 slots，或采用 "寄存器数组 in-frame" 策略避免 stack maps。Value 无 `repr(C)`，JIT 不得构造/解构；所有 Value 操作必须经 `extern "C"` helper。

**(e) Future REQ-009（arena/GcHandle 化）**：REQ-BAOJS-009 要求"JS 对象图入受控句柄/根，不保留循环泄漏 Rc 图"。一旦 GC 从 Rc-trial-deletion 迁移到 arena-based GcHandle，JIT 必须切换到 stack-map-based root enumeration（`declare_var_needs_stack_map` + `buffer.user_stack_maps()`），并把 JIT 帧寄存器暴露给 `GcRoot::enumerate_roots`。**Tier-1 JIT 设计应按 GcHandle contract 预留 stack map 路径**，即使 GC v1 不需要。

**结论**：GC 契约兼容 feasible。最低成本路径：Option A（寄存器数组 in-frame + helper-mediated Value handling），JIT 帧的 registers 是 `Vec<Value>`（已 enumerable root path），GC soundness 零额外 root 注册。Option B（stack-map-based）延后到 REQ-009 arena wave。

---

## 9. 许可证

| crate | license | 与 baojs `MIT OR Apache-2.0` 兼容？ |
|---|---|---|
| cranelift* 0.130.2（15 个） | Apache-2.0 WITH LLVM-exception | ✅ Apache-2.0 arm 覆盖；LLVM exception 为额外许可 |
| regalloc2 0.15.4 | Apache-2.0 WITH LLVM-exception | ✅ |
| object 0.38.1 | Apache-2.0 OR MIT | ✅ |
| wasmtime-internal-core 43.0.2 | Apache-2.0 WITH LLVM-exception | ✅ |
| wasmtime-internal-jit-icache-coherence 43.0.2 | Apache-2.0 WITH LLVM-exception | ✅ |
| wasmtime-internal-unwinder 43.0.2 | Apache-2.0 WITH LLVM-exception | ✅ |
| target-lexicon 0.13.6 | Apache-2.0 WITH LLVM-exception | ✅ |
| hashbrown 0.16.1 | MIT OR Apache-2.0 | ✅ |
| gimli 0.33.x | Apache-2.0 OR MIT | ✅ |
| region 3.0.2 | MIT OR Apache-2.0 | ✅ |
| windows-sys 0.61.2 | MIT OR Apache-2.0 | ✅ |

所有 license 均 permissive，与 baojs 兼容。需要在发布时附带 Apache-2.0 + LLVM-exception 文本。

---

## 10. 风险登记

| # | 风险 | 严重度 | 缓解 |
|---|---|---|---|
| R1 | **MSRV 阶梯**：0.131.x 要 1.92，0.138.1 要 1.97；baojs rust-version=1.91 | 高 | pin `=0.130.2`（MSRV-exact）或 Commander 裁决提 MSRV 到 1.97 |
| R2 | **Cranelift 0.x API 不稳定**：无 semver 保证；MemoryProvider/JITModule Send 等是近期 API；stack map API 是 user-defined | 高 | 精确 pin；升级前做 API diff 审计；单版本升级 |
| R3 | **无内建 deopt framework**：Cranelift 不提供 deopt/OSR；必须 baojs 自建 | 高 | Tier-1 用 Option A（寄存器数组 in-frame + helper-call deopt）；OSR 延后 |
| R4 | **无 trap handler**：cranelift-jit 不装 signal handler；trap 会 SIGILL | 中 | 避免 trap-based throws；用 helper return code |
| R5 | **内存泄漏**：SystemMemoryProvider Drop 时 leak（保证 fn 指针有效）；recompilation churn 增长 | 中 | ArenaMemoryProvider（stable addresses）；Tier-2 代码卸载需自管（cranelift-jit 无 per-function free，仅 free_memory） |
| R6 | **Windows unwind**：无 RtlAddFunctionTable；JIT 帧无法被 SEH unwind | 中 | panics 不跨 JIT 边界；catch_unwind 在 helper 边界 |
| R7 | **macOS hardened runtime**：Apple Silicon 需 `com.apple.security.cs.allow-jit` entitlement（未实测） | 中 | 非 hardened CLI 可直接运行；发布时 entitlement 配置 |
| R8 | **离线缓存**：farm cache 0 个 cranelift crate；local cache 无 0.130.2 | 中 | farm 网络已验证可达 crates.io（HTTP 200）；首次构建下载 ~15 个新 crate；可预 seed cache |
| R9 | **Value 布局**：Value 是多变体 Rust enum（无 repr(C)），exact size 未测量；stack map entry ≤16 字节 | 高 | JIT 把 Value 当 opaque 16+ 字节；helper-mediated；寄存器数组 in-frame 策略 |
| R10 | **Cross-compile**：JIT host-only；cross target 必走 Object 路径 | 低 | codegen 是 cross-compiler，ObjectModule 支持 ELF/COFF/Mach-O；JIT 仅 host |
| R11 | **JITModule 不暴露 stack maps**：define_function 丢弃 user_stack_maps | 中 | Context::compile + define_function_bytes + ModuleReloc::from_mach_reloc（pub, verified） |
| R12 | **与 bao 主仓无约束**：bao Cargo.lock 中 cranelift 命中数 = 0（verified）；未来并入时 object 0.37.3 vs 0.38.1、hashbrown 多版本并存 | 低 | baojs 独立 workspace；P5 集成时 cargo 允许多版本 |

---

## 11. 推荐 Cargo.toml 片段（MSRV-exact 策略）

```toml
[dependencies]
# @trace REQ-BAOJS-011 Cranelift JIT/tiering — 版本经专研确认 (docs/cranelift-evaluation.md §3)
# MSRV 1.91.0 == baojs workspace rust-version 1.91 (resolver 3 MSRV-aware)
# 全家族必须同一 0.130.2（intra-deps 为 ^0.130.2 / =0.130.2 exact）
cranelift-codegen  = { version = "=0.130.2", default-features = false, features = ["std", "unwind", "host-arch", "timing"] }
cranelift-frontend = { version = "=0.130.2", default-features = false, features = ["std"] }
cranelift-jit      = { version = "=0.130.2" }   # default = [] ; selinux-fix / wasmtime-unwinder 可选
cranelift-module   = { version = "=0.130.2", default-features = false, features = ["std"] }
cranelift-native   = { version = "=0.130.2", default-features = false, features = ["std"] }
# 可选：AOT object-file 路径（ELF/COFF/Mach-O）
cranelift-object   = { version = "=0.130.2", default-features = false, features = ["std"] }
# 可选：cross-arch 编译时开启 all-native-arch
# cranelift-codegen = { version = "=0.130.2", features = ["all-native-arch"] }
```

若 Commander 选择 "latest stable" 策略：把所有 `=0.130.2` 改为 `=0.138.1`，并把 workspace `rust-version` 从 `1.91` 提到 `1.97`（cranelift 0.138.1 MSRV 1.97.0）。

---

## 12. 待决事项（留给 Commander）

1. **版本策略**：`=0.130.2`（MSRV-exact，与 REQ-BAOJS-007 precedent 一致） vs `=0.138.1`（latest stable，MSRV 1.97）。影响 `Cargo.toml` workspace `rust-version` 文本。
2. **Deopt 设计**：Option A（寄存器数组 in-frame，Tier-1 可行，无 stack map 依赖）vs Option B（stack-map-based 精确 deopt，延后到 REQ-009 arena wave）。
3. **Object-file 路径**：JIT-only 是否够用；cranelift-object 不 emit stack maps，GC roots 仍走 helper-mediated 策略。
4. **Tiering 粒度**：function-level only（无 OSR）vs 含 loop-header OSR（Cranelift 无 OSR helper，需自建）。

---

## 附录 A：数据来源与测量方法

- 版本/MSRV/license/yanked：crates.io REST API `/api/v1/crates/{name}` 与 `/versions`（2026-12-13 实测，带 `User-Agent` 头；API 要求 User-Agent，已遵守）。
- 依赖图：`/api/v1/crates/{name}/{version}/dependencies`（2026-12-13 实测）。
- API 覆盖/stack map 机制：解包 tarball 源码对照（cranelift-codegen/0.130.2、cranelift-jit/0.130.2、cranelift-frontend/0.130.2、cranelift-object/0.130.2、cranelift-module/0.130.2、cranelift-codegen-meta/0.130.2、cranelift-native/0.130.2、cranelift-umbrella/0.130.2、object/0.38.1），grep/search_code 语义检索（未编译）。
- 工具链：`rustc --version` 本机；farm 容器 probe（只读 `docker compose run`，未 build）。
- bao 仓一致性：`Cargo.lock` 文本解析（Python `tomllib`-free 手动 split，只读）。
- 缓存/网络：farm 容器 probe（只读）。
- 本任务未运行任何 `cargo build/test/check/clippy/bench`（硬约束遵守）；所有版本/MSRV/license/日期均为 crates.io 实测值，未编译测量的数值（如 Value 字节尺寸）在报告中明确标注为"静态推断/未测量"。

## 附录 B：关键 URL

- crates.io cranelift: https://crates.io/crates/cranelift
- crates.io cranelift-codegen: https://crates.io/crates/cranelift-codegen
- crates.io cranelift-jit: https://crates.io/crates/cranelift-jit
- crates.io cranelift-frontend: https://crates.io/crates/cranelift-frontend
- crates.io cranelift-module: https://crates.io/crates/cranelift-module
- crates.io cranelift-object: https://crates.io/crates/cranelift-object
- crates.io cranelift-native: https://crates.io/crates/cranelift-native
- docs.rs cranelift-codegen 0.130.2: https://docs.rs/cranelift-codegen/0.130.2/cranelift_codegen/
- docs.rs cranelift-jit 0.130.2: https://docs.rs/cranelift-jit/0.130.2/cranelift_jit/
- Cranelift README (v43.0.2): https://raw.githubusercontent.com/bytecodealliance/wasmtime/v43.0.2/cranelift/README.md
- baojs SPEC REQ-BAOJS-011: `/home/putao/code/rust/baojs/SPEC/02-SYSTEM.html` (data-req="REQ-BAOJS-011")
- baojs PRD PRD-REQ-BAOJS-011: `/home/putao/code/rust/baojs/PRD/06-ACCEPTANCE.html`
- baojs design risk: `/home/putao/code/rust/baojs/openspec/changes/baojs-full-development-plan/design.md` L58
- icu4x-evaluation precedent: `/home/putao/code/rust/baojs/docs/icu4x-evaluation.md`

---

**证据链结论**：baojs REQ-BAOJS-011 的 "Cranelift 版本经专研确认" 验收标准现已有可复核的测量依据——crates.io 实测最高 MSRV ≤ 1.91 的 stable cranelift 线为 0.130.2（MSRV 1.91.0，发布 2026-04-30，Apache-2.0 WITH LLVM-exception，non-yanked，全家族 17 个 crate MSRV 一致 1.91.0）；deopt/GC 兼容性 feasible 但 requires baojs 自建 machinery（Cranelift 无内建 deopt）；target triple 矩阵 Linux/macOS/Windows x86_64 + aarch64 + s390x/riscv64 全覆盖（JIT host-only，Object path ELF/COFF/Mach-O）。