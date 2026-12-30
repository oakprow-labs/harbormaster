# 166. A line nested too deep is refused, and triple quotes are masked

Status: accepted, 2026-12-30.

## Context

- The writer promised not to write a line the reader would skip, but wrote lines nested deeper than the parser takes.
- A value in triple quotes was read as an empty value and kept.

## Decision

- **The writer refuses** a line nested 128 levels or more. It measures the finished line in one pass without recursion.
- **A value in triple quotes** ends at the first of those quotes that no backslash escapes. With no end, it is masked to the end of the text, as a private key block is.
- **A cost that is NaN or infinite** is left out, together with `cost_covers`.

## Rejected

- Only correcting the comment: the log would still hold lines that cannot be read.
- Walking the event's values before they are serialized: more code, over every free JSON field. This alternative is the author's own.
- Masking an unclosed triple quote to the end of its line: the later lines of the secret would stay. This alternative is the author's own.
- Ending a triple quoted value at escaped quotes too: the rest of the secret would stay. This alternative is the author's own.

## Consequences

- A value the caller builds thousands of levels deep can overflow the stack before the check.
- An unclosed triple quote after a secret name hides the rest of the text. So can closing quotes right after a secret name, which are read as opening ones.
- A literal string that ends in a backslash, as TOML allows, is read as unclosed and hides more than needed.
- Revisit: a caller builds arguments from input with no depth limit; check the values before serializing them, in `crates/atif/src/write.rs`.
