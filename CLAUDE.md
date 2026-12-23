# baojs

自研纯 Rust JavaScript 引擎（ECMA-262 ES2020 语义面，无分级），目标是替代 `vendor/mozjs`（治理锚：父仓 bao 的 PRD-REQ-PURE-010；本仓 SPEC REQ-BAOJS-013）。

- 独立 git 仓（分支 `pure-rust-eval`），与 `/home/putao/code/rust/bao` 是兄弟主权仓。
- PRD → SPEC 派生链：`PRD/`（PRD-REQ-BAOJS-*）→ `SPEC/`（REQ-BAOJS-*，groundedIn 指向 PRD-REQ）。本文件不承载产品契约。
- 开发计划：`openspec/changes/baojs-full-development-plan/tasks.md`（C-E-W-V 串行单写者模型：`crates/interpreter` 共享写域同一时刻只有一个实现任务）。
- 依赖钉：`num-bigint =0.4.6`、`regress =0.12.0`（utf16）、`icu =2.4.0` 系、Cranelift `=0.130.2`（待接线）。禁 BOA 系列库（PRD-REQ-BAOJS-001）。
- 纪律：E 禁 cargo build/test/clippy（波末 farm 单路 V）；rustfmt `--edition 2024 --check` 是波内唯一合法自检；禁占位/fallback/假绿测。
- 编译与测试一律走 farm（同父仓 bao 的 build-farm-ops 纪律），本机 cargo 即违规。
