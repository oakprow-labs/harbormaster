# 165. Secrets are masked before text is cut

Status: proposed, 2026-12-30.

## Context

- A log keeps commands, pieces of output and the agent's own short texts. Any of them can hold a secret.
- A cut made first could split a secret, and the part left over would no longer be recognised.
- The text comes from programs and web pages, so it may be built to make a search slow.

## Decision

- **One function** masks and then cuts. It returns the text and its `modified_fields` entry, or no entry if nothing changed. A second one gives the entry for something left out, with its size in our own `extensions`.
- **Found:** known key prefixes, private key blocks (to the end of the text if the end line is missing), passwords in web addresses, bearer tokens, web tokens, and values after names that contain `TOKEN`, `SECRET`, `PASSWORD`, `API_KEY` or `APIKEY`, with `-` read as `_`.
- **The end of a colour code, `%XX` and an escaped line end** count as the start of a word.
- **A scheme word** (`bearer`, `basic`, `token`) after a name is followed only if a blank comes after it. On its own it is kept, unless the name contains `PASSWORD`.
- **A string prefix** of up to three of `b f r u L $ # @` before a quote, as in `f"..."`, is kept and what is inside the quotes is masked.
- **A line that ends in `\`** after a flag or a separator is followed to the next line.
- **A flag value that starts with one dash** is masked if it has at least 16 characters.
- **A value of digits only, or an unquoted `null`, `true`, `false`, `None` or `nil`,** is kept unless the name contains `PASSWORD`, so that counts such as `token_count = 12` stay. Counts in another form, such as `4,096`, `1.2k` or `12.5`, are masked.
- **Each secret becomes `[REDACTED]`.** The entry has `strategy: masked`, `reason: secret`, and for each kind a code and a count. A secret that overlaps an earlier one is masked with it and counted once.
- **A cut** keeps whole characters and is marked `head_tail`, with the size after masking.
- **Time grows in line with the length.** Every search goes forward only.
- **Our own search,** with no regular expression library.
- **It cannot find every secret.**

## Rejected

- Cutting first and masking the kept pieces: a secret across the cut would leave a part behind.
- The `regex` crate: a new dependency for a few fixed forms.
- Masking every long random-looking string: it would hide commit ids, hashes and paths, which a reader of the log needs.
- Masking digits after every such name: it would hide token counts. This alternative is the author's own.
- Looking for key prefixes after every `_` and `-`: it would mask more ordinary names. This alternative is the author's own.

## Consequences

- Not found, among others:
  - a secret with no known form and no telling name;
  - a key with a letter, digit, `_` or `-` directly before it, such as `my_<key>`;
  - `Authorization: Basic ...` or `Authorization: token ...`, and a bearer token of letters only;
  - a user name that is the token, as in `https://<token>@host`, and the rest of a password in a web address that holds an unencoded `/`, `?` or `#`;
  - `set TOKEN value`, `token("x")`, `<password>x</password>`, and arguments as a list, such as `["--token","x"]`;
  - a password in an address with escaped slashes (`https:\/\/u:x@h`), a value in triple quotes, `${PASSWORD-x}`, `curl -u me:x`, a flag with one dash (`-token x`), and a default in a call such as `get('TOKEN', 'x')`;
  - a value on the line after `password:` without a `\`, and a value joined from parts, such as `PASSWORD=''"x"`;
  - JSON lists and objects under such a name, YAML block values such as `password: |`, and the later lines of a quoted value;
  - `password != "x"`, and typed declarations other than `&str`, `str`, `string` and `String`;
  - a colour code between a name and its value (the code may be masked and a quoted value left), or between `Bearer` and its token, and `Bearer%20x` or `token%3Dx` for a value without a known form;
  - the part of an unquoted value after a blank or quote, and its trailing `)`, `}`, `]`, `,` or `;`;
  - a key block whose first line was cut off before this function saw it;
  - a secret made only of digits under a name without `PASSWORD`, and a flag value that starts with one dash and is shorter than 16 characters.
- Some harmless text is masked, such as `token: String` or `let token = self.next();` in source code, `unexpected token: EOF`, or a long name that starts with `sk-`, such as `sk-learn-contrib-packages-list`.
- The function sees only text. A caller that holds a value apart from its name has to deal with the name.
- Revisit: a trial shows a kind of secret that gets through, or masking that hides too much; add or narrow a rule in `crates/atif/src/mask.rs` with a test. Logs already written keep what they hold.

Edit (2026-12-30): two entries of "Not found" are now found: a password in an address with escaped slashes (`https:\/\/u:x@h`), and a value in triple quotes. A triple quoted value with no end is masked to the end of the text; an escaped quote does not end it. Closing quotes right after a secret name, as in `"""run --token="""`, are read as opening ones, so text is masked up to the next triple quotes or the end. Triple quotes that are themselves escaped are still not found. A docstring after a name such as `class Token:` on the same line is now masked too.

Edit (2027-01-01): a value after one of the four types is now also found if there is no blank before the `=`, as in `password: str="x"`, after `==` or `===`, and on the next line if this one ends in `\` after the type or the `=`. Before, the type was masked and the value left. An unquoted value with no blank in it, such as `password: str=abc`, is still masked whole. A scheme word is followed after a type too, so `token: str= bearer x` hides `x`. One on its own after a type is kept, as elsewhere; before, it was masked. With no blank before it, as in `token: str=bearer x`, `x` is still not found.
