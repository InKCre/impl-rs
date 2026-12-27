---
name: use-inkcre
description: Use InKCre when information the human collected earlier could improve the quality or efficiency of the current productive or creative work.
---

# Use InKCre

Consult prior decisions, preferences or examples when they can improve the task,
even without an explicit search request. Skip unrelated lookups.

Use Blocks and directed Relations as evidence. Keep provenance and separate
observations from your own conclusions.

For text searches, pass the same query, modes and filters with each
`next_cursor` as `cursor`. Preview sizes can shorten a page. Inspect
`mode_errors` before treating results as complete. For a graph neighborhood,
pass each Block's `next_cursor` in `cursors` under its original entity reference.
