# Split-model test (2026-11-29)

Can a small local model work the tickets of a plan made by a strong one? One plan (`plan.json`, by qwen3.8-max from `spec.txt`), worked in a bubblewrap box (`box.sh`, `run.sh`, `drive.py`). `accept.py` was written before any plan or code existed; no model saw it. Every approval was answered by the driver, which is safe only inside the box.

| Worker | Tickets done | Real tool calls | Checks | Time |
|---|---|---|---|---|
| TwIL-LM3 3B, 16k, run 1 | 0/6 | 0 | 0/18 | 177 s |
| TwIL-LM3 3B, 16k, run 2 | 0/6 | 0 | 0/18 | 160 s |
| qwen-plus (control, one run) | 6/6 | 102 (65 approvals) | 18/18 | 243 s |

- Verify was set to run on qwen-plus; with TwIL it was never reached.
- TwIL-LM3 writes tool calls as text and invents their results ("the smoke test passed", nothing written).
- Asked directly through Ollama to create one file: TwIL-LM3 0 of 6 real calls (it does receive the tools; 3 of 6 were a correct call written as text), gemma4:e2b 6 of 6.
- A first attempt (driver bug, no model ran) was discarded.
- **Stopped by the owner, no results:** TwIL-8B (`hf.co/prithivMLmods/TwIL-8B-GGUF:Q4_K_M`). Its settings stop at `<think>`, not yet checked. gemma4:e2b hasn't been run on the plan.

To repeat: the scripts expect a scratch folder `$T` with `box/proj`, `box/ph/config/config.toml` (model, provider address, `[mcp] import_claude = false`, `[lsp] enabled = false`), `box/run`, `out/plan.json`, and the key in `QWEN_API_KEY`.
