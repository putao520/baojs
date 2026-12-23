# Verification baseline evidence — 2026-12-12

独立复算（Python 3 -I 直读原始文件，无引擎/联网），与只读研究代理 baojs-corpus-audit 交叉一致。全部数值可由列出的源文件复算。

## 语料与分母

- 清单：`crates/harness/data/test262-smoke.json`，revision `169bb1606b2fa39589677883e833eb5ebf210cd9`，5,451 条路径全唯一（unique=5451），sha256 `ce19e5d422b9dd0aaf8542e26e0786fedbf4054837d2e97463393a91fbd80a70`；counts={total 5451, positive 1201, parse_negative 4250, skipped_extra_includes 1496}。
- P2z 产物：`bao/.claude/baojs-test262-p2z.jsonl` 5,451 行/unique 5,451，与清单路径集合精确相等（set_equal=true），sha256 `fcf8c2c87006ae7f20202affdb71654f89ef9fdcd35313f6d0aceaa45f6f1b68`。
- 分类（复算 Counter）：`positive:pass=1073`、`positive:fail=34`、`positive:unsupported(engine-surface)=94`、`parse_negative:parse_pass=4250`。**正例分母 = 1,201 条清单 positive 候选（89.34% pass）**，不是 5,451、也不是全量 test262。
- P2y→P2z 状态迁移（复算）：`unsupported(engine-surface)→pass=67`、`unsupported(engine-surface)→fail=13`。
- **34 条 fail 全部只有 sloppy variant**（复算 fail_variant_modes={"sloppy":34}）；harness `main.rs:641-649` 首个 variant fail 即 `break`——strict variant 未执行，不得当作已测。

## farm V29 日志（`bao/.claude/v-farm-baojs-p2z.log`）

- BUILD_RC=0 / TREE_RC=0 / BOA_HITS=0 / TESTS_RC=0 / **T262_RC=1** / BENCH_RC=0（逐行 grep 复算）。
- 日志 sha256 `17b2a73e1ab6be1722b620eb0d1cd382585b4bf49ffe9be163169e73454a01ea`。
- T262_RC=1 与 34 fail 并存：不可称 test262 全绿。

## Bench 基线与 P2/P1 比值（复算）

- 独立仓唯一持久基线：`bench/baseline.json`（schema baojs-bench-baseline-v1，measured=true，P1 形态 2026-12-10 farm 重测，8 cases all ok）。
- P2z log :593-602 有同 8 workload 实测（BENCH_RC=0），但**独立仓尚无 P2 持久基线**（缺口为事实）。
- P2/P1 ns_per_op 比值（复算）：arith-loop 1.427 / array-index 1.505 / bitwise-loop 1.756 / compare-branch 1.683 / fib-recursion 2.282 / function-calls 1.801 / object-property 1.766 / string-concat 1.934。
- **判定：P2 全部 8 workload 慢于 P1 基线 1.4×–2.3×，触发「性能回退 >5% 禁收口」条款**。注：metric=compile+execute 端到端，P2 新增语义面（对象模型/异常/BigInt/生成器等）会抬高 compile 侧成本，比值不能直接归因为执行退化——需 profile 驱动归因后才能定性，已登记为 tasks.md 任务。

## 客观残留

1. T262_RC=1（34 fail + 94 engine-surface）。
2. strict variant 未执行（首 fail break，main.rs:641-649）。
3. host_face_missing = detachArrayBuffer / AbstractModuleSource / agent（真缺失，不占位）。
4. 本机无 test262 checkout（`baojs/test262` 不存在）——pinned 上游文件存在性/树干净性不可离线复核（清单 needs_test262_checkout=true）。
5. manifest 顶层 note/host_note 为 P1 陈旧描述，与 P2z 实态（1,073 pass / 0 host-environment）不一致（文档漂移）。
6. P2u/P2v JSONL 字节相同（重复产物，代理实测）。
