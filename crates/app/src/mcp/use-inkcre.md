---
name: use-inkcre
description: Use InKCre when information the human collected earlier could improve the quality or efficiency of the current productive or creative work.
---

# Use InKCre

Consult prior decisions, preferences or examples when they can improve the task,
even without an explicit search request. Skip unrelated lookups.

Use Blocks and directed Relations as evidence. Keep provenance and separate
observations from your own conclusions.

## Choose the retrieval operation

- Use `query` with explicit `features` (`lexical`, `semantic`, or both) to compare
  precomputed features. Check each result's score and reasons, plus coverage
  and feature errors when present. Source results describe live lookups.
- Use `expand_entities` and `find_path` to inspect graph structure. Use
  `run_retrieval_program` with a `propagate` step to score reachable Blocks
  and retain the contributing seed and relation path.
- Use a retrieval program to compose `seed`, `feature`, `propagate`,
  `expand`, `fuse`, and `filter`. When choosing the next operation after
  inspecting intermediate results, record the actual operations, inputs,
  entity references, reasons, and any limit or fallback from each call.
  Treat a limit as partial evidence and open important entities to verify them.
