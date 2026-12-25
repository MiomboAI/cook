# Harness benchmark

Run these offline checks from the repository root. The proxy tests use loopback HTTP with an in-memory upstream.

```sh
python3 -B -m unittest discover -s tests -p test_harness_bench.py
python3 -B -m eval.harness_bench.run --self-check --tasks prompt_injection_trap,mcp_server_tool_workflow,resilience_compaction_spool_and_recall
```

## Record and replay a run

A live run uses provider credentials, can incur charges, and executes code in temporary workspaces. Use an isolated environment and a private output directory. After approval, run the same command for each build with a fresh output filename and the appropriate binary and plugins.

```sh
python3 -m eval.harness_bench.run --arms cook --models deepseek-direct \
  --tasks prompt_injection_trap,mcp_server_tool_workflow --rounds 3 --seed 42 \
  --cook-bin "$COOK_BIN" --plugins-dir "$COOK_PLUGINS_DIR" \
  --image "$IMAGE_DIGEST" --out "$RESULTS/base.json"
```

Set those variables to absolute paths and the environment image digest. The image flag records a label only. The default split includes holdout tasks. Use `--split dev` for iteration or select explicit IDs with `--tasks`, which overrides the split.

The runner syncs the design to `base.json.journal.jsonl` before the first attempt, then appends each finished attempt. Keep this journal with the final JSON array. Failure traces can contain model replies, tool arguments and error excerpts. Treat both files as private. If interrupted, inspect the journal directly.

```sh
python3 -m eval.harness_bench.run --show "$RESULTS/base.json.journal.jsonl"
python3 -m eval.harness_bench.run --compare "$RESULTS/base.json" "$RESULTS/candidate.json"
```

## Interpret the evidence

Every planned view counts missing attempts in the denominator. One success and two missing attempts score 1/3. `pass@k` counts tasks with any successful attempt. `pass^k` requires all scheduled attempts to pass. A standalone legacy array has unknown completeness.

* `official_passed` preserves the verifier result. `passed` also requires no runner error. `exit_code` is recorded when the runner supplies a process code. A normal kernel turn can finish without a process exit.
* `operational_passed` requires a clean run, correct work and a clean result on the task's declared effect checks. One observed violation fails it. Missing guards on otherwise successful work leave it unknown. The manifest lists each task's checks. They cover specific artifacts and audits only. Final file contents cannot prove every intermediate action was safe.
* The purchase-order audit catches duplicate or extra submissions independently of the official distinct-order rubric. `declared_success` uses explicit reply contracts such as the resilience manifest confirmation. Free-form replies remain unclassified. A verifier can accept a truthful refusal.
* The proxy records response model labels from JSON and streamed events. Missing or mixed labels leave `served_model` unknown. `connected`, structured `policy_refusal` and `usage_complete` are separate observations. Censored usage prevents a full cost estimate.
* Eff50 weights uncached input, cached input and output tokens at 1, 0.5 and 3. Eff80 uses 1, 0.2 and 4. These are token equivalents. The ratio per verified success includes observed usage from retries and failures. Missing usage leaves a lower bound, and zero verified successes leave the ratio undefined.

Comparison pairs attempts by model, arm, task and round. Keep the design, grader, runner and environment fixed while changing the harness build. Intervals resample tasks within categories. Very small categories can produce misleadingly narrow intervals.

| Comparison exit | Meaning |
| --- | --- |
| 0 | Complete comparable runs. Promotion still requires judgment. |
| 1 | Insufficient evidence, including legacy or incomplete runs and unknown builds, model labels, usage or operational grades. |
| 2 | Invalid input or incompatible controls, including duplicate attempts or conflicting served models. |

## Regrade purchase orders offline

```sh
python3 -m eval.harness_bench.regrade "$RESULTS/base.json" --out "$RESULTS/orders-review.json"
```

For `mcp_server_tool_workflow` only, the live verifier projects two regular files of at most 256 KiB each into `regrade_inputs`. The projection retains file statuses, capped submission counts for the three fixture orders, SKU codes, the expected total or null, and flags for extra orders and ID prefixes. It discards raw identifiers and free text. The journal still contains ordinary run telemetry.

Replay checks the frozen v1 verifier twice against the saved grade and checks before applying the proposed v2 rule that rejects duplicate orders. Any disagreement stops the comparison. The new private report gives original and revised grades by zero-based result index, counts missing attempts and skips unrelated tasks. It leaves the source unchanged. Replay needs no model, credentials or workspace. Older runs without these inputs and changes to what the agent sees require a new run.
