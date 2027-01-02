# 210. Hide the value, keep what only introduces it, and mark each kind once

Status: accepted, 2027-01-02.

## Context

The mask (ADR 0165) left a secret visible after a type with no blank before `=`, after `==`, on a continued line, and in a prefixed string with escaped quotes. Reading more text as a string has a risk: the quote may end a string that holds the name, and the next name is then hidden from the search. The writer started a subagent from a replayed line (against ADR 0170), lost the mark of an argument's name when its value was marked too, and removed raw files while the runs could not be listed (against ADR 0177).

## Decision

- A value after `str`, `&str`, `string` or `String` is found with or without a blank before `=`, after `==` or `===`, and after a `\` at the line end. A scheme word is followed after a type too.
- A string prefix followed by an escaped quote is read as one followed by a bare quote: the prefix is kept and the inside is masked.
- That escaped quote opens nothing if the same one stands right before the name and no quote closes the name: it then closes the string around both.
- The words are read twice, once with these new forms and once without them. What the second reading finds is hidden too, unless the first read a value after the same word.
- A replayed user line is passed over before it can start or resume a subagent.
- An argument has one mark for its name and its value, with one entry and one count for each kind of secret. Of two cuts, that of the value is given.
- No raw files are removed while the runs cannot be listed. Known runs are still followed.

## Rejected

- Following a type after any separator: it would mask more ordinary text (author's own).
- Keeping `f\` masked together with the value: the masked text would differ from that of a bare quote (author's own).
- One reading that searches on inside a value read the new way: a name found there can read a quoted value past its end and skip names that were found before, and the time could grow faster than the length of the text (author's own).
- Masking to the end of the line or text whenever such a value holds a secret name: it would hide much ordinary source code (author's own).
- Looking back through the whole line for a string that is still open: more code, and the time could grow faster than the length of the text (author's own).
- Judging by what follows the escaped quote: a secret that starts with a blank or a mark would be shown (author's own).
- Counting an empty list or object as one value in `has_more_values`: the overcount only makes the limit stricter, and it is now written in the doc comment (author's own).
- Tests that would fix a visible secret as the right answer, such as a private key header without closing dashes (author's own).

## Consequences

- Digits after a type and `==` under a name without PASSWORD, and a scheme word on its own after a type, are now shown, as ADR 0165 does for them elsewhere.
- A value of up to three prefix letters before an escaped closing quote, where the name does not stand right after the opening quote, is read as a prefix: it is shown, and the text up to the next escaped quote or the end of the line is masked. A later value under a secret name is still hidden. Revisit: if this is seen in logs; follow the open string along the line in `crates/atif/src/mask.rs`. Cheap to change.
- The words are searched twice, each time going forward only. Revisit: if masking is too slow; make one pass that gives both readings, in `words()` in `crates/atif/src/mask.rs`. Cheap to change.
- A new form of value goes into the first reading only, so that it cannot hide less than before.
- Types other than `str`, `&str`, `string` and `String`, such as `str | None` or `Optional[str]`, are still not found. Revisit: if such declarations are seen in logs; add them to `typed_value()` in `crates/atif/src/mask.rs`. Cheap to change.
- The mark of an argument is log content with the same fields and codes. Revisit: if a reader needs to tell the name from the value; that would need a new field, which is costlier to change once logs exist.