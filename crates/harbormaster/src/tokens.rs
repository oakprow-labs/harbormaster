//! The list of the machines' tokens (ADR 0199). A server keeps a SHA-256 of each token, so
//! the list holds none. Nothing here puts a token, a hash or a part of the list in a message.

use std::fmt;
use std::hint::black_box;

use crewlog::Error;
use sha2::{Digest, Sha256};

type Hash = [u8; 32];

/// The names our own commands write under, on whichever machine they run: the import of a
/// plan, a person's rejection of a result and the waker's switch.
const IMPORT: &str = "harbormaster";
const PERSON: &str = "person";
const WAKER: &str = "harbormaster-waker";
const RESERVED: [&str; 3] = [IMPORT, PERSON, WAKER];

/// Two, so that a token can be replaced without a gap.
const PER_MACHINE: usize = 2;

/// A field of a request that writes, and the name in it (ADR 0200). The assignee of a task
/// is not one: it says whom the task is for, not who writes.
#[derive(Clone, Copy)]
pub(crate) enum Name<'a> {
    /// Who holds a claim.
    Owner(&'a str),
    CreatedBy(&'a str),
    /// The author of a note.
    Author(&'a str),
}

impl Name<'_> {
    /// Refuses a name that a connection of `machine` may not write: any but the machine's
    /// own, which is `machine` or starts with `machine/`, and the names of our own commands
    /// that this field takes.
    pub(crate) fn check(self, machine: &str) -> Result<(), Error> {
        // `person` is for the author of a failure report, which no request makes yet.
        let (field, name, commands): (_, _, &[&str]) = match self {
            Self::Owner(name) => ("owner", name, &[]),
            Self::CreatedBy(name) => ("created_by", name, &[IMPORT, WAKER]),
            Self::Author(name) => ("author", name, &[IMPORT]),
        };
        let own = name
            .strip_prefix(machine)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        if own || commands.contains(&name) {
            return Ok(());
        }
        Err(Error::Refused {
            code: "wrong_machine".into(),
            message: format!(
                "this token is for the machine {machine}: write `{field}` as {machine}, or as \
                 {machine}/ and a session, for example {machine}/alice"
            ),
        })
    }
}

/// Which tokens a server takes, and the machine each one names.
#[derive(Clone)]
pub struct Tokens {
    entries: Vec<(String, Hash)>,
}

impl Tokens {
    /// Reads a list `machine=hash,machine=hash`, as `HARBORMASTER_TOKENS` holds it. The hash
    /// is the SHA-256 of the token in hexadecimal.
    ///
    /// The list must not be empty. A machine has one or two hashes, no hash is listed twice,
    /// none is the hash of the empty token, and a machine is not named as [`Tokens::entry`]
    /// refuses. An error names an entry by its place alone.
    pub fn parse(list: &str) -> Result<Self, Error> {
        if list.trim().is_empty() {
            return Err(Error::Config("bad token list: it is empty".into()));
        }
        let mut entries: Vec<(String, Hash)> = Vec::new();
        for (at, entry) in list.split(',').enumerate() {
            let bad = |why: &str| Error::Config(format!("bad token list, entry {}: {why}", at + 1));
            let (machine, hex) = entry
                .trim()
                .split_once('=')
                .ok_or_else(|| bad("expected machine=hash"))?;
            check_name(machine).map_err(bad)?;
            let hash = from_hex(hex).ok_or_else(|| bad("the hash is not 64 hexadecimal digits"))?;
            if hash == hash_of("") {
                return Err(bad("this is the hash of an empty token"));
            }
            if entries.iter().any(|(_, listed)| *listed == hash) {
                return Err(bad("this hash is listed before"));
            }
            if entries.iter().filter(|(m, _)| m == machine).count() == PER_MACHINE {
                return Err(bad("this machine has two hashes already"));
            }
            entries.push((machine.to_owned(), hash));
        }
        Ok(Self { entries })
    }

    /// The entry of a list that lets `token` in as `machine`.
    ///
    /// A machine name is not empty, has no space, control character, `/`, `=` or `,`, and
    /// is not `harbormaster`, `person` or `harbormaster-waker`. The token is not empty.
    pub fn entry(machine: &str, token: &str) -> Result<String, Error> {
        check_name(machine).map_err(|why| Error::Config(format!("bad machine name: {why}")))?;
        if token.is_empty() {
            return Err(Error::Config("bad token: it is empty".into()));
        }
        let hex: String = hash_of(token).iter().map(|b| format!("{b:02x}")).collect();
        Ok(format!("{machine}={hex}"))
    }

    /// The machine that `token` belongs to. Every entry is compared in full, so the time
    /// taken does not tell how close a wrong token came.
    pub(crate) fn machine(&self, token: &str) -> Option<&str> {
        let given = hash_of(token);
        let mut found = None;
        for (machine, listed) in &self.entries {
            if same(&given, listed) && !token.is_empty() {
                found = Some(machine.as_str());
            }
        }
        found
    }
}

/// Shows the machines, not the hashes.
impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let machines = self.entries.iter().map(|(machine, _)| machine);
        f.debug_list().entries(machines).finish()
    }
}

fn check_name(machine: &str) -> Result<(), &'static str> {
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '/' | '=' | ',');
    if machine.is_empty() {
        Err("the machine has no name")
    } else if machine.chars().any(odd) {
        Err("a machine name has no space, control character, '/', '=' or ','")
    } else if RESERVED.contains(&machine) {
        Err("this name belongs to harbormaster's own commands")
    } else {
        Ok(())
    }
}

fn hash_of(token: &str) -> Hash {
    Sha256::digest(token.as_bytes()).into()
}

fn from_hex(hex: &str) -> Option<Hash> {
    let mut hash = Hash::default();
    if hex.len() != 2 * hash.len() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(hash)
}

/// Compares without stopping at the first byte that differs.
fn same(a: &Hash, b: &Hash) -> bool {
    let differ = a.iter().zip(b).fold(0, |seen, (x, y)| seen | (x ^ y));
    black_box(differ) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `parse` refuses such a list, and the match does not rest on that.
    #[test]
    fn the_empty_token_matches_no_entry() {
        let entries = vec![("pc".to_owned(), hash_of(""))];
        assert_eq!(Tokens { entries }.machine(""), None);
    }

    #[test]
    fn hashes_are_the_same_only_if_every_byte_is() {
        let hash = hash_of("a");
        assert!(same(&hash, &hash));
        for at in 0..hash.len() {
            for bit in [1, 128] {
                let mut other = hash;
                other[at] ^= bit;
                assert!(!same(&hash, &other), "byte {at}, bit {bit}");
            }
        }
    }
}
