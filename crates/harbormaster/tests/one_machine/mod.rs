//! The backup, restore and upgrade commands of docs/ONE-MACHINE.md, run as they stand but for
//! the port, `NAME` and `VERSION`, in a home folder of their own.

use std::fs;
use std::os::unix::fs::symlink;

use super::*;

const PAGE: &str = include_str!("../../../../docs/ONE-MACHINE.md");

// A change to these blocks has to be made here too, so the tests run nothing they were not
// written for.
const SCRIPT: &str = r#"```sh
cat > ~/.local/bin/harbormaster-backup <<'EOF'
#!/bin/sh
set -eu
keep=48
hm="$HOME/.local/bin/harbormaster"
dir="$HOME/.local/share/harbormaster/backups"
mkdir -p -m 700 "$dir"
file="$dir/crew-$(date -u +%Y%m%d-%H%M%S).backup"

find "$dir" -name 'crew-*.backup.partial' -mtime +0 -exec rm -f -- {} +
tries=0
until made=$("$hm" backup 127.0.0.1:7878 "$file"); do
  tries=$((tries + 1))
  [ "$tries" -lt 6 ] || exit 1
  sleep 5
done
echo "$made"
made=${made#backed up }
made=${made%% to *}
if ! read=$("$hm" restore "$file" turso://:memory:) || [ "${read#restored }" != "$made" ]; then
  rm -f -- "$dir"/crew-*.backup.bad
  mv "$file" "$file.bad"
  echo "check failed, kept as $file.bad: $read" >&2
  exit 1
fi
echo "$read"

set -- "$dir"/crew-*.backup
while [ "$#" -gt "$keep" ]; do
  rm -- "$1"
  shift
done
EOF
chmod 755 ~/.local/bin/harbormaster-backup
~/.local/bin/harbormaster-backup
```
"#;

const RESTORE: &str = r#"```sh
d=~/.local/share/harbormaster
old=$d/old-$(date +%F-%H%M%S)
mkdir -m 700 "$old" "$old/new" &&
~/.local/bin/harbormaster restore "$d/backups/NAME.backup" "turso://$old/new/crew.db" &&
systemctl --user stop harbormaster-backup.timer harbormaster &&
find "$d" -maxdepth 1 -name 'crew.db*' -exec mv -t "$old" {} + &&
mv "$old"/new/crew.db* "$d"/ && rmdir "$old/new" &&
systemctl --user start harbormaster harbormaster-backup.timer
```
"#;

const UPGRADE: &str = r#"   ```sh
   V=VERSION
   ~/.local/bin/harbormaster backup 127.0.0.1:7878 ~/.local/share/harbormaster/before-$V.backup
   ```
"#;

/// `systemctl` for the restore block. It notes each call and how many old boards have been
/// moved aside by then, and on `stop` it ends the server, which is `$SERVER`.
const SYSTEMCTL: &str = r#"systemctl() {
  echo "$* $(ls "$HOME"/.local/share/harbormaster/old-*/crew.db 2>/dev/null | wc -l)" \
    >> "$HOME/calls"
  [ "$2" = stop ] || return 0
  kill "$SERVER"
  for i in $(seq 600); do
    grep -q '^State:[[:space:]]*Z' "/proc/$SERVER/status" && return 0
    sleep 0.1
  done
  return 1
}
"#;

struct Home {
    dir: Dir,
    data: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = Dir::new("home");
        let data = dir.0.join(".local/share/harbormaster");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(dir.0.join(".local/bin")).unwrap();
        symlink(PROGRAM, dir.0.join(".local/bin/harbormaster")).unwrap();
        Self { dir, data }
    }

    /// A server on the page's board, with one task.
    fn server(&self) -> Server {
        let url = format!("turso://{}", self.data.join("crew.db").display());
        let server = Server::start(&url);
        add_task(&server, "before");
        server
    }

    /// Runs a block of the page, which the page must still hold word for word.
    fn run(&self, block: &str, server: &Server, changes: &[(&str, &str)]) -> Output {
        assert!(PAGE.contains(block), "the page changed: {block}");
        let mut script = block.replace("```sh", "").replace("```", "");
        script = script.replace("127.0.0.1:7878", &server.addr);
        for (from, to) in changes {
            script = script.replace(from, to);
        }
        Command::new("sh")
            .args(["-c", &format!("{SYSTEMCTL}{script}")])
            .env("HOME", &self.dir.0)
            .env("SERVER", server.child.id().to_string())
            .output()
            .unwrap()
    }

    /// The names in the data folder, or below it, that start with `prefix`.
    fn names(&self, folder: &str, prefix: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.data.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(prefix))
            .collect();
        names.sort();
        names
    }

    fn path(&self, name: &str) -> String {
        self.data.join(name).to_str().unwrap().to_owned()
    }
}

fn add_task(server: &Server, id: &str) {
    let task = json!({"op":"insert_task","id":id,"title":"x"});
    assert_eq!(Conn::open(&server.addr).ask(&task)["ok"], true);
}

fn task_ids(board: &Snapshot) -> Vec<&str> {
    let mut ids: Vec<_> = board.tasks.iter().map(|task| task.id.as_str()).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn the_backup_script_keeps_the_newest_48_and_leaves_the_upgrade_backup() {
    let home = Home::new();
    let server = home.server();
    let out = home.run(UPGRADE, &server, &[("VERSION", "NEXT")]);
    assert!(out.status.success(), "{}", said(&out));
    fs::create_dir(home.data.join("backups")).unwrap();
    let old: Vec<_> = (0..48)
        .map(|i| format!("crew-20000101-0000{i:02}.backup"))
        .collect();
    for name in &old {
        fs::write(home.data.join("backups").join(name), "old").unwrap();
    }

    let limit = json!({"op":"set_repo_limit","repo":"web","limit":1});
    assert_eq!(Conn::open(&server.addr).ask(&limit)["ok"], true);

    let out = home.run(SCRIPT, &server, &[]);

    assert!(out.status.success(), "{}", said(&out));
    let kept = home.names("backups", "");
    assert_eq!(kept.len(), 48, "{kept:?}");
    assert_eq!(kept[..47], old[1..]);
    let new = home.path(&format!("backups/{}", kept[47]));
    let counts = "1 tasks and 0 notes, and 1 repo limit";
    let expected = format!("backed up {counts} to {new}\nrestored {counts}\n");
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    assert_eq!(task_ids(&read(&new)), ["before"]);
    let upgrade = read(&home.path("before-NEXT.backup"));
    assert_eq!(task_ids(&upgrade), ["before"]);
}

#[test]
fn the_restore_block_stops_the_server_only_for_a_backup_that_restores() {
    let home = Home::new();
    let server = home.server();
    fs::create_dir(home.data.join("backups")).unwrap();
    succeeds(&["backup", &server.addr, &home.path("backups/good.backup")]);
    add_task(&server, "after");

    let out = home.run(RESTORE, &server, &[("NAME", "wrong")]);

    assert!(!out.status.success());
    assert!(!home.dir.0.join("calls").exists());
    let reply = Conn::open(&server.addr).ask(&json!({"op":"list_tasks"}));
    assert_eq!(reply["tasks"].as_array().unwrap().len(), 2, "{reply}");
    let failed = home.names("", "old-");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(home.names(&failed[0], ""), ["new"]);
    assert!(home.names(&format!("{}/new", failed[0]), "").is_empty());
    fs::remove_dir_all(home.data.join(&failed[0])).unwrap();

    let out = home.run(RESTORE, &server, &[("NAME", "good")]);

    assert!(out.status.success(), "{}", said(&out));
    let calls = fs::read_to_string(home.dir.0.join("calls")).unwrap();
    assert_eq!(
        calls,
        "--user stop harbormaster-backup.timer harbormaster 0\n\
         --user start harbormaster harbormaster-backup.timer 1\n"
    );
    drop(server);
    let old = home.names("", "old-");
    assert_eq!(old.len(), 1, "{old:?}");
    assert!(!home.data.join(&old[0]).join("new").exists());
    let board = |file: String| {
        run(async {
            let db = connect(&format!("turso://{file}")).await.unwrap();
            db.migrate().await.unwrap();
            db.snapshot().await.unwrap()
        })
    };
    let old_board = board(home.path(&format!("{}/crew.db", old[0])));
    assert_eq!(task_ids(&old_board), ["after", "before"]);
    assert_eq!(
        without_versions(board(home.path("crew.db"))),
        without_versions(read(&home.path("backups/good.backup")))
    );
}
