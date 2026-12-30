# 177. follow keeps the logs of the runs it follows

Status: accepted, 2026-12-30.

## Context
`follow` runs the rules of `clean`, which count a log that has not changed for two days as ended. A run can be that quiet and still be followed, and its log could then be removed while the run went on. The errors of `convert` did not say which of its two paths they were about.

## Decision
- The clean of `follow` leaves out every run the watch still follows, including one that is broken or left alone. Their logs are neither removed nor counted towards the size limit. The public `clean` is unchanged.
- An error in opening STREAM or making LOG begins with `STREAM: ` or `LOG: `. The path itself is not printed.

## Rejected
- Counting followed logs towards the size limit without removing them: quiet runs would push out other ended logs.
- Printing the path: it can hold any bytes, and the usage words are enough to tell the two apart.

These alternatives are the author's own.

## Consequences
- The logs of followed runs can take the folder over the size limit, by at most 32 MiB for each log that the writer wrote.
- The log of a run that stays broken or left alone is kept as long as its run folder is there.
- A `clean` run beside `follow` can still remove the quiet log of a followed run.
- If the streams folder cannot be listed at the first look, `follow` still cleans, and a run it has not listed yet is not protected. Its stream stays.
- Revisit: if kept logs fill the disk; count them in `clean_but` and remove only the others. Cheap to change.

Edit (2026-12-30): a run whose log has ended is not one the watch still follows, although it is remembered while its run folder is there. Its log goes by the rules of `clean`, except that it does not go by age while removing its raw output fails (ADR 0175). This also replaces what ADR 0175 says about the hourly clean and the log of a followed or broken run.
