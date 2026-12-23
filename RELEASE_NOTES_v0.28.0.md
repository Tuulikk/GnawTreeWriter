# GnawTreeWriter — Release Notes (v0.28.0)

**Date:** 2026-12-16
**Type:** Minor release (one new warning signal; backward compatible)

## Summary

`GTW_DOC_SECTION` — the last signal from the tool-choice study's table
(docs/TOOL_CHOICE_STUDY.md). A **multi-line document block** via text anchor
in a heading-structured `.md`/`.markdown` document now warns: sections are
addressable by heading text (`locate { name: heading } → edit_node`), so
the block has a named home address that the text anchor lacks.

## Benefits

* The `quick_replace` answer (CLI stderr + MCP `warnings[]`) gets the code
  `GTW_DOC_SECTION` when: the file is `.md`/`.markdown`, the replacement is ≥ 3
  lines, and the document has heading lines.
* One-line swaps and non-md files stay silent — sanctioned forms do not
  trigger the risk layer (M14 test: `markdown_block_warns_doc_section_but_plain_swap_and_rs_stay_silent`).
* Advisory as before — never denies.

## Background

Live class from an agent session 2026-12-15: document edits were made via
text anchors despite PAYLOAD warnings. With all seven signals from the study's
table delivered (BLOCK/GROWTH/NARROW/CHAIN/DOC_SECTION + NEAR-MISS hint +
hint hierarchy), the risk layer is complete on the quick_replace path.

## Upgrade

No breaking change, no migration. Other in this version: the code-index
artifact is regenerated (self-excluding render since 0.27.0).
