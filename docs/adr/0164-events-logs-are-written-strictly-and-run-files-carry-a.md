# 164. Events logs are written strictly, and run files carry a format number

Status: proposed, 2026-12-30.

## Context

`harbormaster-atif` reads [ATIF 2](https://github.com/harbor-framework/atif) events logs. A writer of such logs and the waker also need one way to write events and times, to describe a run and to make files.

## Decision

- The writer writes `meta` first, then one event on each line, in one write. It uses the same types as the reader. An unknown field is not written, and `null` is removed from free JSON too.
- It refuses an event with no trajectory id, event id or time, and a line that the reader would skip for its size or number of values.
- Times are written as `YYYY-MM-DDTHH:MM:SS.mmmZ`, so that two of them compare as text. A time with the same shape and up to nine fraction digits is cut to three. Other RFC 3339 forms are refused, and so is second 60.
- The date arithmetic is our own, by the [civil-from-days method](https://howardhinnant.github.io/date_algorithms.html).
- `about.json` and `end.json` start with `format: 1`. Another number, or none, is refused. Unknown fields are ignored.
- Our fields under `dev.oakprow.harbormaster` are one type and are written whole. A reported cost is always written with what it covers.
- New files have mode 0600 and folders 0700 from the moment they are made. A file is opened only after a check that it is a plain one.

## Rejected

All of these are the author's own.

- Writing `null` for unknown values. A reader could take it for a known value.
- A date or time crate. The two functions are short, and the crate stays near dependency-free.
- Accepting every RFC 3339 offset in the time check. Text in different offsets does not compare in time order.
- `O_NOFOLLOW` and `O_NONBLOCK` on opening. Without `unsafe` or another dependency the flag values would be written by hand for each system.
- A format number as a field of each type. A caller could then write a wrong one.

## Consequences

- A change to the meaning of `about.json` or `end.json` needs a new format number.
- Something can take a file's place between the check and the opening. The manual is to say so.
- On Windows new files and folders get the rights of the folder they are in.
- `null` is removed from lists too, so `[1,null,2]` is logged as `[1,2]`: logged arguments can differ from the real ones, and two different calls can look the same.
- The writer does not check how deeply JSON is nested, nor the form of a time or that an action has an id. Its callers must.
- The types are built by their fields, so a new field changes their callers. All of them are in this repository.
  Revisit: the crate is published; mark the types `#[non_exhaustive]` and add constructors.

Edit (2026-12-30): the writer now refuses a line nested 128 levels or more, which the reader would skip. The form of a time and the id of an action are still for the caller.
