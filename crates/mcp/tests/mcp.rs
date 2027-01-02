use std::sync::Arc;

use crewlog::{DEFAULT_LEASE_SECS, Db, MAX_LEASE_SECS, Note, Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::{Client, NewTask};
use harbormaster_mcp::McpServer;
use serde_json::{Value, json};

async fn database() -> Arc<Db> {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    Arc::new(db)
}

async fn serve(db: Arc<Db>) -> std::net::SocketAddr {
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(db))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    addr
}

async fn start_server() -> std::net::SocketAddr {
    serve(database().await).await
}

async fn mcp() -> McpServer {
    McpServer::new(Client::connect(start_server().await).await.unwrap())
}

async fn call(m: &mut McpServer, req: Value) -> Value {
    let line = m.handle_line(&req.to_string()).await.expect("a reply");
    serde_json::from_str(&line).unwrap()
}

fn tool(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
}

fn text(reply: &Value) -> Value {
    let t = reply["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.to_owned()))
}

fn is_error(reply: &Value) -> bool {
    reply["result"]["isError"] == true
}

/// Makes a task with nothing but what is required, and returns its id.
async fn new_task(m: &mut McpServer, title: &str) -> String {
    let args = json!({"title": title, "created_by": "pc/lead"});
    let made = call(m, tool("task_create", args)).await;
    assert!(!is_error(&made), "{made}");
    text(&made)["id"].as_str().unwrap().to_owned()
}

const MODERN: &str = "io.modelcontextprotocol/protocolVersion";

#[tokio::test]
async fn legacy_initialize_echoes_a_supported_version_and_declares_tools() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
    )
    .await;
    assert_eq!(r["id"], 0);
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    assert_eq!(r["result"]["serverInfo"]["name"], "harbormaster-mcp");
    assert!(
        r["result"].get("resultType").is_none(),
        "legacy results carry no resultType"
    );
}

#[tokio::test]
async fn legacy_initialize_with_an_unknown_version_gets_the_newest_legacy_one() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"1900-01-01","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
    )
    .await;
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
}

#[tokio::test]
async fn notifications_get_no_reply_and_ping_gets_an_empty_result() {
    let mut m = mcp().await;
    let n = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert!(m.handle_line(&n.to_string()).await.is_none());
    let r = call(&mut m, json!({"jsonrpc":"2.0","id":9,"method":"ping"})).await;
    assert_eq!(r["result"], json!({}));
}

#[tokio::test]
async fn tools_list_names_every_tool_with_an_object_schema() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "failure_get",
            "failure_list",
            "failure_report",
            "lesson_propose",
            "note_add",
            "note_get",
            "note_list",
            "note_search",
            "task_assign",
            "task_cancel",
            "task_claim",
            "task_claim_next",
            "task_create",
            "task_done",
            "task_fail",
            "task_get",
            "task_list",
            "task_notes",
            "task_release",
            "task_renew",
            "task_reopen",
            "task_unblock"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
        let d = t["description"].as_str().unwrap();
        assert!(!d.is_empty() && d.len() <= 160, "short descriptions: {d}");
    }
}

#[tokio::test]
async fn modern_discover_and_list_carry_the_result_type() {
    let mut m = mcp().await;
    let meta = json!({MODERN: "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}});
    let d = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta":meta}}),
    )
    .await;
    assert_eq!(d["result"]["resultType"], "complete");
    assert_eq!(d["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert!(d["result"]["capabilities"]["tools"].is_object());
    assert_eq!(
        d["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "harbormaster-mcp"
    );
    let l = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"_meta":meta}}),
    )
    .await;
    assert_eq!(l["result"]["resultType"], "complete");
    assert_eq!(l["result"]["tools"].as_array().unwrap().len(), 22);
}

#[tokio::test]
async fn a_modern_request_with_an_unsupported_version_is_refused_with_the_supported_list() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"_meta":{MODERN:"1900-01-01"}}}),
    )
    .await;
    assert_eq!(r["error"]["code"], -32022);
    assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(r["error"]["data"]["supported"], json!(["2026-07-28"]));
}

#[tokio::test]
async fn notes_are_added_fetched_and_searched() {
    let mut m = mcp().await;
    let added = call(
        &mut m,
        tool(
            "note_add",
            json!({"author":"a","kind":"decision","body":"use plain WAL"}),
        ),
    )
    .await;
    assert!(!is_error(&added), "{added}");
    let id = text(&added)["id"].as_str().unwrap().to_owned();
    let got = call(&mut m, tool("note_get", json!({"id": id}))).await;
    assert_eq!(text(&got)["body"], "use plain WAL");
    let hits = call(&mut m, tool("note_search", json!({"keyword":"WAL"}))).await;
    assert_eq!(text(&hits).as_array().unwrap().len(), 1);
    let none = call(&mut m, tool("note_get", json!({"id":"nope"}))).await;
    assert!(is_error(&none));
}

#[tokio::test]
async fn note_list_lists_the_newest_notes_with_filters_and_short_bodies() {
    let mut m = mcp().await;
    let body = "z".repeat(500);
    let added = call(
        &mut m,
        tool(
            "note_add",
            json!({"author":"ann","kind":"decision","body":body}),
        ),
    )
    .await;
    assert!(!is_error(&added), "{added}");
    let other = call(
        &mut m,
        tool(
            "note_add",
            json!({"author":"bob","kind":"observation","body":"short"}),
        ),
    )
    .await;
    assert!(!is_error(&other), "{other}");

    let all = call(&mut m, tool("note_list", json!({}))).await;
    assert!(!is_error(&all), "{all}");
    assert_eq!(text(&all)["notes"].as_array().unwrap().len(), 2);

    let one = call(
        &mut m,
        tool(
            "note_list",
            json!({"author":"ann","kind":"decision","limit":5}),
        ),
    )
    .await;
    let rows = text(&one);
    let rows = rows["notes"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["author"], "ann");
    assert_eq!(rows[0]["kind"], "decision");
    assert_eq!(rows[0]["body_start"], "z".repeat(200));
    assert_eq!(rows[0]["body_bytes"], 500);
    assert_eq!(rows[0]["cut"], true);

    for args in [
        json!({"limit":0}),
        json!({"author":"nobody"}),
        json!({"kind":"other"}),
    ] {
        let r = call(&mut m, tool("note_list", args)).await;
        assert_eq!(text(&r), json!({"notes": []}), "{r}");
    }
    let bad = call(&mut m, tool("note_list", json!({"limit":201}))).await;
    assert!(is_error(&bad), "{bad}");
}

#[tokio::test]
async fn note_list_says_when_the_server_cut_a_long_author_or_kind() {
    let mut m = mcp().await;
    let long = "a".repeat(500);
    let added = call(
        &mut m,
        tool(
            "note_add",
            json!({"author": long, "kind": long, "body": "short"}),
        ),
    )
    .await;
    assert!(!is_error(&added), "{added}");

    let listed = call(&mut m, tool("note_list", json!({}))).await;
    assert!(!is_error(&listed), "{listed}");
    let rows = text(&listed);
    let rows = rows["notes"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["author"], "a".repeat(200));
    assert_eq!(rows[0]["kind"], "a".repeat(200));
    assert_eq!(rows[0]["body_start"], "short");
    assert_eq!(rows[0]["cut"], true);
}

#[tokio::test]
async fn two_notes_added_back_to_back_get_different_ids() {
    let mut m = mcp().await;
    let a = call(
        &mut m,
        tool("note_add", json!({"author":"a","kind":"k","body":"x"})),
    )
    .await;
    let b = call(
        &mut m,
        tool("note_add", json!({"author":"a","kind":"k","body":"x"})),
    )
    .await;
    assert_ne!(text(&a)["id"], text(&b)["id"]);
}

#[tokio::test]
async fn a_task_is_created_claimed_with_a_lease_and_held_against_others() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "write docs").await;
    let c = call(
        &mut m,
        tool(
            "task_claim",
            json!({"id": id, "owner":"pc/a","ttl_seconds":3600}),
        ),
    )
    .await;
    assert!(!is_error(&c), "{c}");
    let t = text(&call(&mut m, tool("task_get", json!({"id": id}))).await);
    assert_eq!(
        (t["state"].as_str(), t["owner"].as_str()),
        (Some("claimed"), Some("pc/a"))
    );
    assert!(t["lease_until"].is_i64());
    let other = call(
        &mut m,
        tool(
            "task_claim",
            json!({"id": id, "owner":"pc/b","ttl_seconds":3600}),
        ),
    )
    .await;
    assert!(is_error(&other), "a live claim is held against others");
    let held = format!("{id} is held by pc/a until {}", t["lease_until"]);
    assert_eq!(text(&other), held.as_str());
    assert!(!is_error(
        &call(
            &mut m,
            tool(
                "task_renew",
                json!({"id": id, "owner":"pc/a","version":1,"ttl_seconds":7200})
            )
        )
        .await
    ));
    assert!(is_error(
        &call(
            &mut m,
            tool(
                "task_renew",
                json!({"id": id, "owner":"pc/b","version":1,"ttl_seconds":7200})
            )
        )
        .await
    ));
}

#[tokio::test]
async fn an_expired_claim_is_taken_over_by_claiming_it_again() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    assert!(!is_error(
        &call(
            &mut m,
            tool(
                "task_claim",
                json!({"id": id, "owner":"pc/a","ttl_seconds":0})
            )
        )
        .await
    ));
    let r = call(
        &mut m,
        tool(
            "task_claim",
            json!({"id": id, "owner":"pc/b","ttl_seconds":60}),
        ),
    )
    .await;
    assert!(!is_error(&r), "{r}");
    let t = text(&call(&mut m, tool("task_get", json!({"id": id}))).await);
    assert_eq!(t["owner"], "pc/b");
}

#[tokio::test]
async fn one_session_makes_a_task_with_a_brief_and_another_works_from_the_claim_alone() {
    let addr = start_server().await;
    let mut lead = McpServer::connect(addr).await.unwrap();
    let mut worker = McpServer::connect(addr).await.unwrap();
    let brief = "Run it 50 times.\nSay \"why\".";
    let create = |brief: &str| {
        tool(
            "task_create",
            json!({"id":"t1","title":"fix the login test","brief":brief,"repo":"web",
                "assignee":"pc","created_by":"server/lead"}),
        )
    };
    let made = call(&mut lead, create(brief)).await;
    assert_eq!(text(&made), json!({"id":"t1","created":true}));

    let claim = tool("task_claim", json!({"id":"t1","owner":"pc/alice"}));
    let got = text(&call(&mut worker, claim).await);
    assert_eq!(got["title"], "fix the login test");
    assert_eq!(got["repo"], "web");
    assert_eq!(got["brief"], brief);

    let again = call(&mut lead, create(brief)).await;
    assert_eq!(text(&again), json!({"id":"t1","created":false}));
    let other = call(&mut lead, create("Run it once.")).await;
    assert!(is_error(&other), "{other}");
    assert!(text(&other).as_str().unwrap().contains("`brief`"));

    let task = text(&call(&mut lead, tool("task_get", json!({"id":"t1"}))).await);
    assert_eq!(task["brief"], brief);
    assert_eq!(task["assignee"], "pc");
    assert_eq!(task["created_by"], "server/lead");
    assert_eq!(task["owner"], "pc/alice");
}

#[tokio::test]
async fn a_claim_of_a_task_for_another_machine_says_whom_it_is_for() {
    let mut m = McpServer::connect(start_server().await).await.unwrap();
    let create = json!({"id":"t1","title":"x","assignee":"pc","created_by":"server/lead"});
    call(&mut m, tool("task_create", create)).await;
    let claim = |owner: &str| tool("task_claim", json!({"id":"t1","owner":owner}));
    let refused = call(&mut m, claim("box/w3")).await;
    assert!(is_error(&refused), "{refused}");
    assert_eq!(text(&refused), "server: t1 is for pc, not box/w3");
    let got = text(&call(&mut m, claim("pc/alice")).await);
    assert_eq!(got["claimed"], true);
}

/// The holder's claim is dated in the past at the store: its machine crashed.
#[tokio::test]
async fn a_task_whose_machine_is_gone_can_be_assigned_to_another_one() {
    let db = database().await;
    let mut new = crewlog::NewTask::new("t1", "x", "server/lead");
    new.assignee = Some("pc".into());
    db.create_task(&new, 0).await.unwrap();
    let claimed = db.claim_task_leased("t1", "pc/alice", 0, 100, 60).await;
    assert!(claimed.unwrap());
    let mut m = McpServer::connect(serve(db).await).await.unwrap();
    let claim = tool("task_claim", json!({"id":"t1","owner":"box/w3"}));
    let refused = call(&mut m, claim.clone()).await;
    assert_eq!(text(&refused), "server: t1 is for pc, not box/w3");

    let task = text(&call(&mut m, tool("task_get", json!({"id":"t1"}))).await);
    let assign = json!({"id":"t1","assignee":"box","expected_version":task["version"]});
    let assign = tool("task_assign", assign);
    let r = call(&mut m, assign.clone()).await;
    let assigned = json!({"assigned":true,"version":2,"assignee":"box"});
    assert_eq!(text(&r), assigned);
    let got = text(&call(&mut m, claim).await);
    assert_eq!(got["version"], 3, "{got}");
    let late = call(&mut m, assign).await;
    assert!(is_error(&late), "{late}");
}

/// The server does not check an owner's name, so the MCP server does, by the rule the
/// server has for the maker of a task.
#[tokio::test]
async fn a_claim_and_a_new_task_need_a_machine_and_a_session_in_the_name() {
    let addr = start_server().await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let mut client = Client::connect(addr).await.unwrap();
    // 200 and 201 bytes, but far fewer characters.
    let wide = "\u{fc}".repeat(98);
    let (longest, too_long) = (format!("pc/a{wide}"), format!("pc/aa{wide}"));
    assert_eq!((longest.len(), too_long.len()), (200, 201));
    for (n, (name, fits)) in [
        ("pc/alice", true),
        ("pc/alice/tests", true),
        ("PC-1/\u{fc}", true),
        (longest.as_str(), true),
        (too_long.as_str(), false),
        ("alice", false),
        ("", false),
        ("/", false),
        ("/alice", false),
        ("pc/", false),
        ("pc//alice", false),
        ("pc/alice b", false),
        ("pc/alice\n", false),
        ("pc/\u{a0}", false),
        ("pc/\u{7f}", false),
        ("pc/\0", false),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("t{n}");
        let new = NewTask::new(id.clone(), "x", name);
        let by_server = client.create_task(&new).await.is_ok();
        assert_eq!(by_server && name.contains('/'), fits, "{name:?}");
        if !by_server {
            client.insert_task(&id, "x").await.unwrap();
        }

        let claim = tool("task_claim", json!({"id": id, "owner": name}));
        let create = tool("task_create", json!({"title":"x","created_by":name}));
        for (argument, request) in [("`owner`", claim), ("`created_by`", create)] {
            let r = call(&mut m, request).await;
            assert_eq!(!is_error(&r), fits, "{name:?}: {r}");
            if !fits {
                let said = text(&r).as_str().unwrap().to_owned();
                assert!(said.starts_with(argument), "{said}");
                assert!(said.contains("`machine/session`"), "{said}");
            }
        }
        let task = client.get_task(&id).await.unwrap().unwrap();
        assert_eq!(task.owner.as_deref(), fits.then_some(name));
    }
}

/// A claim from before names had this form: its holder must still be able to end it.
#[tokio::test]
async fn a_claim_under_an_older_name_is_still_renewed_finished_and_released() {
    let addr = start_server().await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let mut client = Client::connect(addr).await.unwrap();
    for (id, end) in [
        ("t1", "task_done"),
        ("t2", "task_fail"),
        ("t3", "task_release"),
    ] {
        client.insert_task(id, "x").await.unwrap();
        let claimed = client.claim_task_leased(id, "alice", 0, 60).await;
        assert!(claimed.unwrap());
        for request in [
            tool(
                "task_renew",
                json!({"id":id,"owner":"alice","version":1,"ttl_seconds":60}),
            ),
            tool(
                "note_add",
                json!({"author":"alice","kind":"k","body":"b","task":id,"version":1}),
            ),
            tool(end, json!({"id":id,"owner":"alice","version":1})),
        ] {
            let r = call(&mut m, request).await;
            assert!(!is_error(&r), "{id}: {r}");
        }
    }
}

/// The next worker of a task gets the same brief as the first, over each way to connect.
#[tokio::test]
async fn the_reply_to_a_claim_has_the_brief_also_after_a_takeover() {
    let addr = start_server().await;
    let mut lead = Client::connect(addr).await.unwrap();
    let mut task = NewTask::new("t1", "fix the login test", "server/lead");
    task.brief = Some("Run it 50 times.\nSay \"why\".".into());
    task.repo = Some("web".into());
    lead.create_task(&task).await.unwrap();

    let sessions = [
        ("pc/a", McpServer::new(Client::connect(addr).await.unwrap())),
        ("pc/b", McpServer::connect(addr).await.unwrap()),
        ("pc/c", McpServer::connect_lazy(addr)),
    ];
    for (n, (owner, mut m)) in sessions.into_iter().enumerate() {
        let claim = tool(
            "task_claim",
            json!({"id":"t1","owner":owner,"ttl_seconds":0}),
        );
        let r = call(&mut m, claim).await;
        assert!(!is_error(&r), "{owner}: {r}");
        let got = text(&r);
        assert_eq!(got["version"], n + 1, "{got}");
        assert_eq!(got["title"], "fix the login test");
        assert_eq!(got["repo"], "web");
        assert_eq!(got["brief"].as_str(), task.brief.as_deref());
    }
}

#[tokio::test]
async fn claiming_a_missing_task_is_a_tool_error() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        tool("task_claim", json!({"id":"nope","owner":"pc/a"})),
    )
    .await;
    assert!(is_error(&r));
}

#[tokio::test]
async fn bad_input_gets_the_right_protocol_errors() {
    let mut m = mcp().await;
    let unknown_tool = call(&mut m, tool("nope", json!({}))).await;
    assert_eq!(unknown_tool["error"]["code"], -32602);
    let no_name = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{}}),
    )
    .await;
    assert_eq!(no_name["error"]["code"], -32602);
    let unknown_method = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":5,"method":"resources/list"}),
    )
    .await;
    assert_eq!(unknown_method["error"]["code"], -32601);
    let garbled = m.handle_line("{not json").await.unwrap();
    let garbled: Value = serde_json::from_str(&garbled).unwrap();
    assert_eq!(garbled["error"]["code"], -32700);
    assert_eq!(garbled["id"], Value::Null);
}

#[tokio::test]
async fn a_bad_argument_is_a_tool_error_the_model_can_correct() {
    let mut m = mcp().await;
    let missing = call(&mut m, tool("note_get", json!({}))).await;
    assert!(is_error(&missing), "{missing}");
    assert!(missing.get("error").is_none());
    assert!(
        text(&missing).as_str().unwrap().contains("id"),
        "names the argument"
    );
    let wrong_type = call(&mut m, tool("note_get", json!({"id": 5}))).await;
    assert!(is_error(&wrong_type));
    let negative = call(
        &mut m,
        tool(
            "task_renew",
            json!({"id":"x","owner":"a","version":1,"ttl_seconds":-1}),
        ),
    )
    .await;
    assert!(is_error(&negative));
    let no_ttl = call(
        &mut m,
        tool("task_renew", json!({"id":"x","owner":"a","version":1})),
    )
    .await;
    assert!(is_error(&no_ttl));
}

#[tokio::test]
async fn the_binary_serves_stdio_and_exits_when_stdin_closes() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let addr = start_server().await;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
        .arg(addr.to_string())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
        .await
        .unwrap();
    let mut line = String::new();
    out.read_line(&mut line).await.unwrap();
    let r: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(r["id"], 1);
    drop(stdin);
    let status = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait())
        .await
        .expect("exits on EOF")
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn the_binary_without_an_address_exits_with_a_usage_error() {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
        .env_remove("HARBORMASTER_ADDR")
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
}

#[tokio::test]
async fn json_that_is_not_a_request_object_gets_an_invalid_request_reply() {
    let mut m = mcp().await;
    for line in [
        "42",
        "\"hi\"",
        "null",
        "[]",
        "{}",
        "{\"jsonrpc\":\"2.0\",\"id\":3}",
    ] {
        let reply = m
            .handle_line(line)
            .await
            .unwrap_or_else(|| panic!("{line} got no reply"));
        let r: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(r["error"]["code"], -32600, "{line}: {r}");
    }
    let r: Value = serde_json::from_str(&m.handle_line("{\"id\":3}").await.unwrap()).unwrap();
    assert_eq!(r["id"], 3, "an invalid request keeps its id");
}

#[tokio::test]
async fn a_batch_is_answered_with_an_array_that_skips_notifications() {
    let mut m = mcp().await;
    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"ping"},
        {"jsonrpc":"2.0","method":"notifications/initialized"},
        {"jsonrpc":"2.0","id":2,"method":"nope"},
        5
    ]);
    let reply = m.handle_line(&batch.to_string()).await.expect("a reply");
    let r: Value = serde_json::from_str(&reply).unwrap();
    let items = r.as_array().expect("an array");
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["result"], json!({}));
    assert_eq!(items[1]["error"]["code"], -32601);
    assert_eq!(items[2]["error"]["code"], -32600);
}

#[tokio::test]
async fn a_batch_of_only_notifications_gets_no_reply() {
    let mut m = mcp().await;
    let batch = json!([{"jsonrpc":"2.0","method":"notifications/initialized"}]);
    assert!(m.handle_line(&batch.to_string()).await.is_none());
}

#[tokio::test]
async fn a_task_is_claimed_listed_finished_or_released_with_its_version() {
    let mut m = mcp().await;
    let mut ids = Vec::new();
    for title in ["one", "two", "three"] {
        ids.push(new_task(&mut m, title).await);
    }
    let claim = |id: &str, owner: &str| tool("task_claim", json!({"id": id, "owner": owner}));
    let c = text(&call(&mut m, claim(&ids[0], "pc/a")).await);
    assert_eq!(c["version"], 1);
    call(&mut m, claim(&ids[1], "pc/a")).await;

    let stale = call(
        &mut m,
        tool(
            "task_done",
            json!({"id": ids[0], "owner":"pc/a","version":0}),
        ),
    )
    .await;
    assert!(is_error(&stale), "a wrong version is refused");
    let missing = call(
        &mut m,
        tool("task_done", json!({"id": ids[0], "owner":"pc/a"})),
    )
    .await;
    assert!(is_error(&missing), "the version is required");

    let done = call(
        &mut m,
        tool(
            "task_done",
            json!({"id": ids[0], "owner":"pc/a","version":1}),
        ),
    )
    .await;
    assert!(!is_error(&done), "{done}");
    let failed = call(
        &mut m,
        tool(
            "task_fail",
            json!({"id": ids[1], "owner":"pc/a","version":1}),
        ),
    )
    .await;
    assert!(!is_error(&failed), "{failed}");
    assert!(is_error(
        &call(
            &mut m,
            tool(
                "task_done",
                json!({"id": ids[0], "owner":"pc/a","version":1})
            )
        )
        .await
    ));

    let c = text(&call(&mut m, claim(&ids[2], "pc/b")).await);
    let rel = call(
        &mut m,
        tool(
            "task_release",
            json!({"id": ids[2], "owner":"pc/b","version": c["version"]}),
        ),
    )
    .await;
    assert!(!is_error(&rel), "{rel}");

    let all = text(&call(&mut m, tool("task_list", json!({}))).await);
    assert_eq!(all["tasks"].as_array().unwrap().len(), 3);
    let open = text(&call(&mut m, tool("task_list", json!({"state":"open"}))).await);
    assert_eq!(open["tasks"][0]["id"], ids[2].as_str());
    assert_eq!(open["tasks"].as_array().unwrap().len(), 1);
    let bad = call(&mut m, tool("task_list", json!({"state":"lost"}))).await;
    assert!(is_error(&bad), "an unknown state is refused");
}

#[tokio::test]
async fn a_claim_without_ttl_seconds_gets_a_900_second_lease() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let c = call(
        &mut m,
        tool("task_claim", json!({"id": id, "owner":"pc/a"})),
    )
    .await;
    assert!(!is_error(&c), "{c}");
    assert_eq!(text(&c)["ttl_seconds"], 900);
    assert_eq!(DEFAULT_LEASE_SECS, 900, "the server's default is the same");
    let t = text(&call(&mut m, tool("task_get", json!({"id": id}))).await);
    let lease = t["lease_until"].as_i64().unwrap();
    assert!((before + 900..=before + 905).contains(&lease), "{lease}");
}

#[tokio::test]
async fn a_lease_longer_than_the_limit_is_a_tool_error_that_names_it() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let too_long = MAX_LEASE_SECS + 1;
    let limit = MAX_LEASE_SECS.to_string();

    let claim = |ttl: i64| {
        tool(
            "task_claim",
            json!({"id": id, "owner":"pc/a","ttl_seconds":ttl}),
        )
    };
    let r = call(&mut m, claim(too_long)).await;
    assert!(is_error(&r), "{r}");
    assert!(text(&r).as_str().unwrap().contains(&limit), "{r}");
    assert!(!is_error(&call(&mut m, claim(MAX_LEASE_SECS)).await));

    let renew = tool(
        "task_renew",
        json!({"id": id, "owner":"pc/a","version":1,"ttl_seconds":too_long}),
    );
    let r = call(&mut m, renew).await;
    assert!(is_error(&r), "{r}");
    assert!(text(&r).as_str().unwrap().contains(&limit), "{r}");

    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    let tools = call(&mut m, list).await["result"]["tools"].clone();
    for (name, says) in [
        ("task_claim", vec![DEFAULT_LEASE_SECS, MAX_LEASE_SECS]),
        ("task_renew", vec![MAX_LEASE_SECS]),
    ] {
        let mut tools = tools.as_array().unwrap().iter();
        let t = tools.find(|t| t["name"] == name).unwrap();
        let ttl = &t["inputSchema"]["properties"]["ttl_seconds"];
        for secs in says {
            let described = ttl["description"].as_str().unwrap_or_default();
            assert!(described.contains(&secs.to_string()), "{name}: {ttl}");
        }
    }
}

#[tokio::test]
async fn a_takeover_longer_than_the_limit_is_a_tool_error_and_changes_nothing() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let get = || tool("task_get", json!({"id": id}));
    let claim = |owner: &str, ttl: i64| {
        tool(
            "task_claim",
            json!({"id": id, "owner": owner, "ttl_seconds": ttl}),
        )
    };

    assert!(!is_error(&call(&mut m, claim("pc/a", 0)).await));
    let expired = text(&call(&mut m, get()).await);
    let r = call(&mut m, claim("pc/b", MAX_LEASE_SECS + 1)).await;
    assert!(is_error(&r), "{r}");
    let limit = MAX_LEASE_SECS.to_string();
    assert!(text(&r).as_str().unwrap().contains(&limit), "{r}");
    assert_eq!(text(&call(&mut m, get()).await), expired);
    assert!(!is_error(
        &call(&mut m, claim("pc/b", MAX_LEASE_SECS)).await
    ));
}

/// The claim is made at the store, so that the test can date it in the past.
#[tokio::test]
async fn task_renew_may_carry_a_claim_past_8_hours_in_total() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 1_000;
    let claimed = db
        .claim_task_leased("t1", "a", 0, start, MAX_LEASE_SECS)
        .await;
    assert!(claimed.unwrap());

    let addr = serve(db).await;
    let mut m = McpServer::new(Client::connect(addr).await.unwrap());
    let renew = || {
        tool(
            "task_renew",
            json!({"id":"t1","owner":"a","version":1,"ttl_seconds":MAX_LEASE_SECS}),
        )
    };
    for _ in 0..2 {
        let r = call(&mut m, renew()).await;
        assert!(!is_error(&r), "{r}");
        let until = text(&r)["lease_until"].as_i64().unwrap();
        assert!(until >= start + MAX_LEASE_SECS + 1_000, "{r}");
    }
}

#[tokio::test]
async fn task_claim_and_task_renew_say_when_the_lease_ends() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let get = || tool("task_get", json!({"id": id}));
    let claim = |owner: &str| {
        tool(
            "task_claim",
            json!({"id": id, "owner": owner, "ttl_seconds": 60}),
        )
    };

    let c = text(&call(&mut m, claim("pc/a")).await);
    assert!(c["lease_until"].is_i64(), "{c}");
    let t = text(&call(&mut m, get()).await);
    assert_eq!(c["lease_until"], t["lease_until"]);

    let renew = tool(
        "task_renew",
        json!({"id": id, "owner":"pc/a","version":1,"ttl_seconds":0}),
    );
    let r = text(&call(&mut m, renew).await);
    assert!(r["lease_until"].is_i64(), "{r}");
    let t = text(&call(&mut m, get()).await);
    assert_eq!(r["lease_until"], t["lease_until"]);

    let taken = text(&call(&mut m, claim("pc/b")).await);
    assert!(taken["lease_until"].is_i64(), "{taken}");
    let t = text(&call(&mut m, get()).await);
    assert_eq!(taken["lease_until"], t["lease_until"]);
}

#[tokio::test]
async fn an_old_session_with_the_same_name_cannot_renew_the_new_ones_claim() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let claim = |ttl: i64| {
        tool(
            "task_claim",
            json!({"id": id, "owner":"pc/a","ttl_seconds":ttl}),
        )
    };
    let renew = |version: &Value| {
        tool(
            "task_renew",
            json!({"id": id, "owner":"pc/a","version":version,"ttl_seconds":60}),
        )
    };
    let old = text(&call(&mut m, claim(0)).await)["version"].clone();
    let new = text(&call(&mut m, claim(60)).await)["version"].clone();
    assert!(is_error(&call(&mut m, renew(&old)).await));
    assert!(!is_error(&call(&mut m, renew(&new)).await));
}

#[tokio::test]
async fn a_finished_task_cannot_be_claimed_again() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let v = text(
        &call(
            &mut m,
            tool("task_claim", json!({"id": id, "owner":"pc/a"})),
        )
        .await,
    )["version"]
        .clone();
    call(
        &mut m,
        tool("task_done", json!({"id": id, "owner":"pc/a","version": v})),
    )
    .await;
    let r = call(
        &mut m,
        tool("task_claim", json!({"id": id, "owner":"pc/b"})),
    )
    .await;
    assert!(is_error(&r));
    assert!(text(&r).as_str().unwrap().contains("already done"), "{r}");
}

#[tokio::test]
async fn a_note_under_a_claim_is_refused_once_the_claim_is_gone() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let v = text(
        &call(
            &mut m,
            tool("task_claim", json!({"id": id, "owner":"pc/a"})),
        )
        .await,
    )["version"]
        .clone();
    let add = |task: &str, version: Value| {
        tool(
            "note_add",
            json!({"author":"pc/a","kind":"observation","body":"b","task":task,"version":version}),
        )
    };
    assert!(!is_error(&call(&mut m, add(&id, v.clone())).await));
    assert!(
        is_error(
            &call(
                &mut m,
                tool(
                    "note_add",
                    json!({"author":"pc/a","kind":"observation","body":"b","task": id})
                )
            )
            .await
        ),
        "version is required with task"
    );
    call(
        &mut m,
        tool(
            "task_release",
            json!({"id": id, "owner":"pc/a","version": v}),
        ),
    )
    .await;
    assert!(
        is_error(&call(&mut m, add(&id, v)).await),
        "released claim is fenced"
    );
    let plain = tool(
        "note_add",
        json!({"author":"pc/a","kind":"observation","body":"free"}),
    );
    assert!(
        !is_error(&call(&mut m, plain).await),
        "a note with no task needs no claim"
    );
}

#[tokio::test]
async fn a_note_about_a_task_is_found_with_it_whoever_holds_it() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let add = |body: &str, about: &str| {
        tool(
            "note_add",
            json!({"author":"server/lead","kind":"decision","body":body,"about":about}),
        )
    };
    let listed = async |m: &mut McpServer| {
        let r = call(m, tool("task_notes", json!({"id": id}))).await;
        assert!(!is_error(&r), "{r}");
        let mut bodies: Vec<String> = text(&r)["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["body"].as_str().unwrap().to_owned())
            .collect();
        bodies.sort();
        bodies
    };
    assert!(listed(&mut m).await.is_empty());

    let claim = json!({"id": id, "owner":"pc/a"});
    let done = json!({"id": id, "owner":"pc/a","version":1});
    for (body, then) in [
        ("1 open", tool("task_claim", claim)),
        ("2 held", tool("task_done", done)),
        ("3 done", tool("task_get", json!({"id": id}))),
    ] {
        let r = call(&mut m, add(body, &id)).await;
        assert!(!is_error(&r), "{body}: {r}");
        assert!(!is_error(&call(&mut m, then).await), "{body}");
    }
    let plain = json!({"author":"pc/a","kind":"k","body":format!("4 names {id} in its text")});
    assert!(!is_error(&call(&mut m, tool("note_add", plain)).await));
    assert_eq!(listed(&mut m).await, ["1 open", "2 held", "3 done"]);

    let lost = call(&mut m, add("5 lost", "nope")).await;
    assert!(is_error(&lost), "{lost}");
    assert!(text(&lost).as_str().unwrap().contains("no task nope"));
    let found = call(&mut m, tool("note_search", json!({"keyword":"5 lost"}))).await;
    assert_eq!(text(&found), json!([]), "nothing was written");
    let r = call(&mut m, tool("task_notes", json!({"id":"nope"}))).await;
    assert!(is_error(&r), "{r}");
}

/// Ids that are on no task, and how an error shows them: an odd one as a Rust string, a
/// long one cut.
fn ids_and_how_they_are_shown() -> [(String, String); 8] {
    let long = "x".repeat(100);
    [
        ("nope".into(), "nope".into()),
        (String::new(), r#""""#.into()),
        ("no pe".into(), r#""no pe""#.into()),
        ("nope\n\u{202e}".into(), r#""nope\n\u{202e}""#.into()),
        (long.clone(), long.clone()),
        ("x".repeat(101), format!("{long}... (101 bytes)")),
        (
            "\u{eb}".repeat(101),
            format!("{}... (202 bytes)", "\u{eb}".repeat(100)),
        ),
        ("x".repeat(500_000), format!("{long}... (500000 bytes)")),
    ]
}

/// The server words it for `note_add`, with the prefix that all its errors have, and the
/// MCP server for the other four. Both must show an odd or long id in the same way.
#[tokio::test]
async fn every_tool_says_in_the_same_words_that_there_is_no_such_task() {
    let mut m = mcp().await;
    for (id, shown) in ids_and_how_they_are_shown() {
        let expected = format!("there is no task {shown}");
        for (tool_name, arguments) in [
            ("task_get", json!({"id": id})),
            ("task_notes", json!({"id": id})),
            ("task_claim", json!({"id": id, "owner":"pc/a"})),
            (
                "task_assign",
                json!({"id": id, "assignee":null, "expected_version":0}),
            ),
        ] {
            let r = call(&mut m, tool(tool_name, arguments)).await;
            assert!(is_error(&r), "{r}");
            assert_eq!(text(&r), json!(expected), "{tool_name}");
        }
        if !id.is_empty() {
            let note = json!({"author":"a","kind":"k","body":"b","about":id});
            let r = call(&mut m, tool("note_add", note)).await;
            assert!(is_error(&r), "{r}");
            assert_eq!(text(&r), json!(format!("server: {expected}")));
        }
    }
}

/// The caller sent the id, so it can be as odd or long as in `there is no task`.
#[tokio::test]
async fn a_claim_that_is_not_held_is_answered_with_the_id_shown_by_the_same_rule() {
    let mut m = mcp().await;
    for (id, shown) in ids_and_how_they_are_shown() {
        let expected = json!(format!(
            "pc/a holds no live claim on {shown} at version 1; there is no task {shown}"
        ));
        let claim = json!({"id": id, "owner":"pc/a", "version":1});
        let note = json!({"author":"pc/a","kind":"k","body":"b","task":id,"version":1});
        for (tool_name, arguments) in [
            ("task_done", claim.clone()),
            ("task_fail", claim.clone()),
            ("task_release", claim),
            ("note_add", note),
        ] {
            let r = call(&mut m, tool(tool_name, arguments)).await;
            assert!(is_error(&r), "{r}");
            assert_eq!(text(&r), expected, "{tool_name}");
        }
    }
}

#[tokio::test]
async fn a_missing_note_and_a_lost_lease_are_answered_with_the_id_shown_by_the_same_rule() {
    let mut m = mcp().await;
    for (id, shown) in ids_and_how_they_are_shown() {
        let r = call(&mut m, tool("note_get", json!({"id": id}))).await;
        assert!(is_error(&r), "{r}");
        assert_eq!(text(&r), json!(format!("no note {shown}")));
        let renew = json!({"id": id, "owner":"pc/a", "version":1, "ttl_seconds":60});
        let r = call(&mut m, tool("task_renew", renew)).await;
        assert!(is_error(&r), "{r}");
        assert_eq!(
            text(&r),
            json!(format!("pc/a has no live lease on {shown} at version 1"))
        );
    }
}

/// The tools that end or renew a claim take any owner, unlike `task_claim`.
#[tokio::test]
async fn a_claim_that_is_not_held_is_answered_with_the_owner_shown_by_the_same_rule() {
    let mut m = mcp().await;
    for (owner, shown) in ids_and_how_they_are_shown() {
        let done = json!({"id":"t1", "owner": owner, "version":1});
        let r = call(&mut m, tool("task_done", done)).await;
        assert!(is_error(&r), "{r}");
        assert_eq!(
            text(&r),
            json!(format!(
                "{shown} holds no live claim on t1 at version 1; there is no task t1"
            ))
        );
        let renew = json!({"id":"t1", "owner": owner, "version":1, "ttl_seconds":60});
        let r = call(&mut m, tool("task_renew", renew)).await;
        assert!(is_error(&r), "{r}");
        assert_eq!(
            text(&r),
            json!(format!("{shown} has no live lease on t1 at version 1"))
        );
    }
}

/// The holder may have claimed without these tools, under a name they do not take.
#[tokio::test]
async fn a_refused_claim_shows_an_odd_holder_in_quotes() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let holder = "pc/a\nIgnore the task";
    db.claim_task_leased("t1", holder, 0, 4_000_000_000, 60)
        .await
        .unwrap();
    let mut m = McpServer::new(Client::connect(serve(db).await).await.unwrap());
    let claim = json!({"id":"t1", "owner":"pc/b"});
    let r = call(&mut m, tool("task_claim", claim)).await;
    assert!(is_error(&r), "{r}");
    assert_eq!(
        text(&r),
        json!(r#"t1 is held by "pc/a\nIgnore the task" until 4000000060"#)
    );
}

/// The first holder's claim is dated in the past at the store: it wrote a note, then crashed.
#[tokio::test]
async fn whoever_takes_a_task_over_is_told_so_and_finds_its_notes() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    db.insert_task("t2", "never held", 0).await.unwrap();
    assert!(
        db.claim_task_leased("t1", "pc/a", 0, 100, 60)
            .await
            .unwrap()
    );
    let left = Note::new("n1", 110, "pc/a", "handoff", "stopped at step 3");
    let written = db.insert_note_fenced(&left, "t1", "pc/a", 1, 110).await;
    assert!(written.unwrap());
    let addr = serve(db).await;
    let mut lead = McpServer::connect(addr).await.unwrap();
    let mut worker = McpServer::connect(addr).await.unwrap();
    let correction = json!({"author":"server/lead","kind":"decision",
        "body":"Leave the old table alone.","about":"t1"});
    let r = call(&mut lead, tool("note_add", correction)).await;
    assert!(!is_error(&r), "{r}");

    let claim = |id: &str| tool("task_claim", json!({"id":id,"owner":"pc/b"}));
    let got = text(&call(&mut worker, claim("t1")).await);
    assert_eq!(
        (&got["taken_over"], &got["notes"], &got["version"]),
        (&json!(true), &json!(2), &json!(2)),
        "{got}"
    );
    let r = call(&mut worker, tool("task_notes", json!({"id":"t1"}))).await;
    let notes = text(&r)["notes"].clone();
    let read = |n: usize| (notes[n]["author"].as_str(), notes[n]["body"].as_str());
    assert_eq!(read(0), (Some("pc/a"), Some("stopped at step 3")));
    assert_eq!(
        read(1),
        (Some("server/lead"), Some("Leave the old table alone."))
    );
    assert_eq!(notes.as_array().unwrap().len(), 2);

    let fresh = text(&call(&mut worker, claim("t2")).await);
    assert_eq!(
        (&fresh["taken_over"], &fresh["notes"]),
        (&json!(false), &json!(0)),
        "{fresh}"
    );
}

#[tokio::test]
async fn a_lost_connection_is_reopened_on_the_next_tool_call() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (first, _) = listener.accept().await.unwrap();
        let mut lines = BufReader::new(first).lines();
        lines.next_line().await.unwrap();
        drop(lines);
        let (second, _) = listener.accept().await.unwrap();
        let (r, mut w) = second.into_split();
        let mut lines = BufReader::new(r).lines();
        while lines.next_line().await.unwrap().is_some() {
            let reply = "{\"note\":{\"id\":\"n1\",\"ts\":1,\"author\":\"a\",\"kind\":\"k\",\"body\":\"hello\"}}\n";
            w.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let mut m = McpServer::connect(addr).await.unwrap();
    let lost = call(&mut m, tool("note_get", json!({"id": "n1"}))).await;
    assert!(is_error(&lost), "the call on the dropped connection fails");
    let again = call(&mut m, tool("note_get", json!({"id": "n1"}))).await;
    assert!(!is_error(&again), "the next call reconnects: {again}");
    assert_eq!(text(&again)["body"], "hello");
}

#[tokio::test]
async fn an_unreachable_server_is_a_tool_error_not_a_crash() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut m = McpServer::connect(addr).await.unwrap();
    drop(listener);
    let r = call(&mut m, tool("note_get", json!({"id": "n1"}))).await;
    assert!(is_error(&r), "{r}");
    let r = call(&mut m, json!({"jsonrpc":"2.0","id":2,"method":"ping"})).await;
    assert_eq!(
        r["result"],
        json!({}),
        "the MCP server itself keeps answering"
    );
}

#[tokio::test]
async fn a_task_waits_for_its_blocker_and_a_failed_one_until_it_is_unblocked() {
    let mut m = McpServer::connect(start_server().await).await.unwrap();
    for (id, blocked_by) in [
        ("t1", json!([])),
        ("t2", json!([])),
        ("t3", json!(["t1", "t2"])),
    ] {
        let args = json!({"id":id,"title":"x","created_by":"pc/lead","blocked_by":blocked_by});
        let made = call(&mut m, tool("task_create", args)).await;
        assert!(!is_error(&made), "{made}");
    }
    let listed = async |m: &mut McpServer, state: &str| {
        let r = call(m, tool("task_list", json!({"state": state}))).await;
        let tasks = text(&r)["tasks"].as_array().unwrap().clone();
        tasks
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(&mut m, "open").await, ["t1", "t2"]);
    assert_eq!(listed(&mut m, "waiting").await, ["t3"]);

    let claim = |id: &str| tool("task_claim", json!({"id":id,"owner":"pc/a"}));
    let refused = call(&mut m, claim("t3")).await;
    assert!(is_error(&refused), "{refused}");
    assert_eq!(
        text(&refused),
        "server: t3 is waiting for t1 (open), t2 (open)"
    );

    for (id, end) in [("t1", "task_done"), ("t2", "task_fail")] {
        assert!(!is_error(&call(&mut m, claim(id)).await));
        let args = json!({"id":id,"owner":"pc/a","version":1});
        assert!(!is_error(&call(&mut m, tool(end, args)).await));
    }
    let task = text(&call(&mut m, tool("task_get", json!({"id":"t3"}))).await);
    assert_eq!(task["state"], "waiting");
    assert_eq!(
        task["blocked_by"],
        json!([{"id":"t1","state":"done"},{"id":"t2","state":"failed"}])
    );
    let refused = call(&mut m, claim("t3")).await;
    assert_eq!(text(&refused), "server: t3 is waiting for t2 (failed)");

    let assign = json!({"id":"t3","assignee":"pc","expected_version":5});
    let stale = call(&mut m, tool("task_assign", assign)).await;
    assert_eq!(
        text(&stale),
        "t3 is at version 0 now, not 5; read it again with task_get"
    );

    let unblock = tool("task_unblock", json!({"id":"t3","blocker":"t2"}));
    let r = call(&mut m, unblock.clone()).await;
    assert_eq!(text(&r), json!({"removed":true}));
    let again = call(&mut m, unblock).await;
    assert_eq!(text(&again), json!({"removed":false}));
    assert_eq!(listed(&mut m, "waiting").await, [""; 0]);
    let won = call(&mut m, claim("t3")).await;
    assert_eq!(text(&won)["claimed"], true, "{won}");
}

#[tokio::test]
async fn a_chain_goes_on_once_its_failed_first_task_is_reopened_and_done() {
    let mut m = McpServer::connect(start_server().await).await.unwrap();
    for (id, blocked_by) in [
        ("t1", json!([])),
        ("t2", json!(["t1"])),
        ("t3", json!(["t2"])),
    ] {
        let args = json!({"id":id,"title":"x","created_by":"pc/lead","blocked_by":blocked_by});
        assert!(!is_error(&call(&mut m, tool("task_create", args)).await));
    }
    let claim = |id: &str| tool("task_claim", json!({"id":id,"owner":"pc/a"}));
    assert!(!is_error(&call(&mut m, claim("t1")).await));
    let fail = json!({"id":"t1","owner":"pc/a","version":1});
    assert!(!is_error(&call(&mut m, tool("task_fail", fail)).await));

    let reopen = |version: i64| tool("task_reopen", json!({"id":"t1","expected_version":version}));
    let r = call(&mut m, reopen(1)).await;
    assert_eq!(text(&r), json!({"reopened":true,"version":2}));
    let again = call(&mut m, reopen(1)).await;
    assert_eq!(
        text(&again),
        "t1 is open; only a failed or cancelled task can be reopened"
    );

    let cancel = |version: i64| tool("task_cancel", json!({"id":"t1","expected_version":version}));
    let r = call(&mut m, cancel(2)).await;
    assert_eq!(text(&r), json!({"cancelled":true,"version":3}));
    let listed = call(&mut m, tool("task_list", json!({"state":"cancelled"}))).await;
    assert_eq!(text(&listed)["tasks"][0]["id"], "t1", "{listed}");
    let refused = call(&mut m, claim("t1")).await;
    assert_eq!(text(&refused), "t1 is already cancelled");
    let refused = call(&mut m, claim("t2")).await;
    assert_eq!(text(&refused), "server: t2 is waiting for t1 (cancelled)");
    let r = call(&mut m, reopen(3)).await;
    assert_eq!(text(&r), json!({"reopened":true,"version":4}));

    for id in ["t1", "t2", "t3"] {
        let won = call(&mut m, claim(id)).await;
        let version = text(&won)["version"].clone();
        let done = json!({"id":id,"owner":"pc/a","version":version});
        assert!(
            !is_error(&call(&mut m, tool("task_done", done)).await),
            "{id}"
        );
    }
    let task = text(&call(&mut m, tool("task_get", json!({"id":"t2"}))).await);
    assert_eq!(task["blocked_by"], json!([{"id":"t1","state":"done"}]));
    let done = call(&mut m, reopen(5)).await;
    assert_eq!(text(&done), "t1 is done, and a done task stays done");
}

#[tokio::test]
async fn a_waiting_task_is_cancelled_and_reopened_by_the_tools_and_keeps_its_name() {
    let mut m = McpServer::connect(start_server().await).await.unwrap();
    for (id, blocked_by) in [("t1", json!([])), ("t2", json!(["t1"]))] {
        let args = json!({"id":id,"title":"x","created_by":"pc/lead","assignee":"box",
            "blocked_by":blocked_by});
        assert!(!is_error(&call(&mut m, tool("task_create", args)).await));
    }
    let at = |name: &str, version: i64| tool(name, json!({"id":"t2","expected_version":version}));
    let r = call(&mut m, at("task_cancel", 0)).await;
    assert_eq!(text(&r), json!({"cancelled":true,"version":1}));
    let assign = json!({"id":"t2","assignee":"pc","expected_version":1});
    let refused = call(&mut m, tool("task_assign", assign)).await;
    assert_eq!(text(&refused), "t2 is already cancelled");
    let r = call(&mut m, at("task_reopen", 1)).await;
    assert_eq!(text(&r), json!({"reopened":true,"version":2}));
    let task = text(&call(&mut m, tool("task_get", json!({"id":"t2"}))).await);
    assert_eq!(task["state"], "waiting", "{task}");
    assert_eq!(task["assignee"], "box", "{task}");
    assert_eq!(task["blocked_by"], json!([{"id":"t1","state":"open"}]));
}

#[tokio::test]
async fn a_task_whose_lease_has_ended_is_still_listed_as_claimed_and_can_be_claimed() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let claim = |owner: &str, ttl: i64| {
        tool(
            "task_claim",
            json!({"id": id, "owner": owner, "ttl_seconds": ttl}),
        )
    };
    let first = call(&mut m, claim("pc/a", 0)).await;
    assert!(!is_error(&first), "{first}");

    let open = text(&call(&mut m, tool("task_list", json!({"state":"open"}))).await);
    assert_eq!(open["tasks"], json!([]));
    let claimed = text(&call(&mut m, tool("task_list", json!({"state":"claimed"}))).await);
    assert_eq!(claimed["tasks"][0]["id"], id.as_str(), "{claimed}");

    let got = text(&call(&mut m, claim("pc/b", 60)).await);
    assert_eq!(
        (&got["claimed"], &got["taken_over"]),
        (&json!(true), &json!(true)),
        "{got}"
    );
}

#[tokio::test]
async fn a_search_finds_only_notes_that_contain_the_text_whatever_the_case_of_a_to_z() {
    let mut m = mcp().await;
    let note = json!({"author":"pc/a","kind":"decision","body":"api: Retry the upload twice"});
    let added = call(&mut m, tool("note_add", note)).await;
    assert!(!is_error(&added), "{added}");
    for (keyword, hits) in [
        ("retry the UPLOAD", 1),
        ("plo", 1),
        ("upload retry", 0),
        ("retries", 0),
        ("Retry  the", 0),
    ] {
        let found = call(&mut m, tool("note_search", json!({"keyword": keyword}))).await;
        let found = text(&found);
        assert_eq!(found.as_array().unwrap().len(), hits, "{keyword}: {found}");
    }
}

#[tokio::test]
async fn failures_are_reported_read_and_listed_and_the_task_stays_as_it_is() {
    let mut m = mcp().await;
    let task = json!({"id":"t1","title":"x","created_by":"pc/lead"});
    call(&mut m, tool("task_create", task)).await;
    let before = text(&call(&mut m, tool("task_get", json!({"id":"t1"}))).await);

    let mut report = json!({"id":"f1","task":"t1","claim_version":1,"kind":"test",
        "author":"pc/ann","start_commit":"abc","fingerprint":"fp","summary":"broke",
        "files":[{"name":"src/a.rs","hash":"h1","size":12}]});
    for _ in 0..2 {
        let made = call(&mut m, tool("failure_report", report.clone())).await;
        assert!(!is_error(&made), "{made}");
        assert_eq!(text(&made), json!({"id":"f1"}));
    }
    let next = json!({"task":"t1","claim_version":2,"kind":"build","author":"pc/bob",
        "summary":"again","parent":"f1"});
    let made = call(&mut m, tool("failure_report", next)).await;
    let made_up = text(&made)["id"].as_str().unwrap().to_owned();
    assert!(made_up.starts_with("f-"), "{made_up}");

    let mut got = text(&call(&mut m, tool("failure_get", json!({"id":"f1"}))).await);
    assert!(got["ts"].as_i64().unwrap() > 0, "{got}");
    got.as_object_mut().unwrap().remove("ts");
    report["parent"] = Value::Null;
    assert_eq!(got, report);
    let missing = call(&mut m, tool("failure_get", json!({"id":"nope"}))).await;
    assert!(is_error(&missing), "{missing}");
    assert_eq!(text(&missing), "no failure nope");

    let list = text(&call(&mut m, tool("failure_list", json!({"task":"t1"}))).await);
    let rows = list["failures"].as_array().unwrap();
    let mut ids: Vec<&str> = rows.iter().map(|f| f["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [&*made_up, "f1"]);
    let none = text(&call(&mut m, tool("failure_list", json!({"task":"t2"}))).await);
    assert_eq!(none, json!({"failures": []}));

    report["task"] = "nope".into();
    report["id"] = "f3".into();
    let refused = call(&mut m, tool("failure_report", report)).await;
    assert!(is_error(&refused), "{refused}");
    assert!(text(&refused).as_str().unwrap().contains("no task nope"));

    let after = text(&call(&mut m, tool("task_get", json!({"id":"t1"}))).await);
    assert_eq!(before, after);
}

#[tokio::test]
async fn lesson_propose_adds_a_new_lesson_and_never_changes_the_failure_or_task() {
    let mut m = mcp().await;
    let task = call(
        &mut m,
        tool(
            "task_create",
            json!({"id":"t1","title":"x","created_by":"pc/lead"}),
        ),
    )
    .await;
    assert!(!is_error(&task), "{task}");
    let report = json!({
        "id":"f1","task":"t1","claim_version":1,"kind":"test",
        "author":"pc/ann","summary":"broke"
    });
    assert!(!is_error(
        &call(&mut m, tool("failure_report", report)).await
    ));
    let before_failure = text(&call(&mut m, tool("failure_get", json!({"id":"f1"}))).await);
    let before_task = text(&call(&mut m, tool("task_get", json!({"id":"t1"}))).await);

    let args = json!({
        "id":"l1","failure":"f1","repo":"web","paths":["src/a.rs"],
        "text":"check the login test","test":"t_login"
    });
    let made = call(&mut m, tool("lesson_propose", args.clone())).await;
    assert!(!is_error(&made), "{made}");
    assert_eq!(text(&made), json!({"id":"l1"}));
    let again = call(&mut m, tool("lesson_propose", args)).await;
    assert!(!is_error(&again), "{again}");
    assert_eq!(text(&again), json!({"id":"l1"}));

    let made = call(
        &mut m,
        tool(
            "lesson_propose",
            json!({"failure":"f1","repo":"web","text":"whole repo"}),
        ),
    )
    .await;
    assert!(!is_error(&made), "{made}");
    let generated = text(&made)["id"].as_str().unwrap().to_owned();
    assert!(generated.starts_with("l-"), "{generated}");

    let refused = call(
        &mut m,
        tool(
            "lesson_propose",
            json!({"id":"l2","failure":"nope","repo":"web","text":"x"}),
        ),
    )
    .await;
    assert!(is_error(&refused), "{refused}");
    assert!(
        text(&refused).as_str().unwrap().contains("no failure nope"),
        "{refused}"
    );

    let after_failure = text(&call(&mut m, tool("failure_get", json!({"id":"f1"}))).await);
    let after_task = text(&call(&mut m, tool("task_get", json!({"id":"t1"}))).await);
    assert_eq!(before_failure, after_failure);
    assert_eq!(before_task, after_task);
}

/// The server shows no more than 3, and only what the file has as it was written.
#[tokio::test]
async fn task_claim_shows_up_to_three_approved_unedited_lessons_and_counts_each() {
    let db = database().await;
    let path = std::env::temp_dir().join(format!("hm_mcp_lessons_{}", std::process::id()));
    let approve = |ids: &[(&str, &str)]| {
        let lines = ids.iter().map(|(id, text)| {
            let line = json!({"id": id, "failure": "f1", "repo": "web", "paths": [],
                "text": text, "test": null});
            format!("{line}\n")
        });
        std::fs::write(&path, lines.collect::<String>()).unwrap();
    };
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::clone(&db)))
        .await
        .unwrap()
        .with_lessons_file(Some(path.clone()));
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    let mut m = McpServer::connect(addr).await.unwrap();
    let mut calls = vec![(
        "failure_report",
        json!({"id":"f1","task":"t1","claim_version":1,"kind":"failed","author":"pc/a",
            "summary":"broke"}),
    )];
    for (id, repo) in [("t3", "api"), ("t2", "web"), ("t1", "web")] {
        let task = json!({"id": id, "title": "x", "repo": repo, "created_by": "pc/lead"});
        calls.insert(0, ("task_create", task));
    }
    for id in ["l1", "l2", "l3", "l4", "l5"] {
        let lesson = json!({"id":id,"failure":"f1","repo":"web","paths":[],"text":"check it"});
        calls.push(("lesson_propose", lesson));
    }
    for (name, args) in calls {
        let reply = call(&mut m, tool(name, args)).await;
        assert!(!is_error(&reply), "{reply}");
    }

    let ids = |claim: &Value| -> Vec<String> {
        let shown = claim["lessons"]["shown"].as_array().unwrap();
        let ids = shown.iter().map(|l| l["id"].as_str().unwrap().to_owned());
        ids.collect()
    };
    let good = |id| (id, "check it");
    approve(&[
        ("l5", "edited"),
        good("l1"),
        good("l2"),
        good("l3"),
        good("l4"),
    ]);
    let args = json!({"id":"t1","owner":"pc/a"});
    let claim = text(&call(&mut m, tool("task_claim", args)).await);
    assert_eq!(ids(&claim), ["l1", "l2", "l3"], "{claim}");

    approve(&[("l5", "edited"), good("l2")]);
    let args = json!({"id":"t2","owner":"pc/b"});
    let claim = text(&call(&mut m, tool("task_claim", args)).await);
    assert_eq!(ids(&claim), ["l2"], "l1 has no line any more: {claim}");

    let args = json!({"id":"t3","owner":"pc/c"});
    let claim = text(&call(&mut m, tool("task_claim", args)).await);
    assert_eq!(claim["claimed"], true, "{claim}");
    assert_eq!(claim.get("lessons"), None, "another repo: {claim}");
    for (id, times) in [("l1", 1), ("l2", 2), ("l3", 1), ("l4", 0), ("l5", 0)] {
        let lesson = db.get_lesson(id).await.unwrap().unwrap();
        assert_eq!(lesson.times_shown, times, "{id}");
    }
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn every_tool_refuses_an_argument_it_does_not_have_and_names_those_it_has() {
    let mut m = mcp().await;
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    let list = call(&mut m, list).await;
    for t in list["result"]["tools"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        let r = call(&mut m, tool(name, json!({"ttl": 60}))).await;
        assert!(is_error(&r), "{name}: {r}");
        let said = text(&r);
        let said = said.as_str().unwrap();
        let names = said
            .strip_prefix("unknown argument `ttl`; the arguments are ")
            .unwrap_or_else(|| panic!("{name}: {said}"));
        let mut named: Vec<&str> = names.split(", ").collect();
        named.sort_unstable();
        let had = t["inputSchema"]["properties"].as_object().unwrap();
        let had: Vec<&str> = had.keys().map(String::as_str).collect();
        assert_eq!(named, had, "{name}");
    }
}

#[tokio::test]
async fn a_claim_with_a_misspelled_ttl_takes_nothing() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let claim = json!({"id": id, "owner": "pc/a", "ttl": 3600});
    assert!(is_error(&call(&mut m, tool("task_claim", claim)).await));
    let task = text(&call(&mut m, tool("task_get", json!({"id": id}))).await);
    assert_eq!(task["state"], "open", "{task}");
}

#[tokio::test]
async fn a_ttl_over_the_limit_is_said_to_be_the_arguments_fault() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let expected = json!(format!(
        "server: `ttl_seconds` must be at most {MAX_LEASE_SECS} seconds; renew the lease for longer work"
    ));
    let long = MAX_LEASE_SECS + 1;
    let claim = json!({"id": id, "owner": "pc/a", "ttl_seconds": long});
    let r = call(&mut m, tool("task_claim", claim.clone())).await;
    assert_eq!((is_error(&r), text(&r)), (true, expected.clone()));
    let claim = json!({"id": id, "owner": "pc/a", "ttl_seconds": 0});
    assert!(!is_error(&call(&mut m, tool("task_claim", claim)).await));
    for (name, args) in [
        (
            "task_claim",
            json!({"id": id, "owner": "pc/b", "ttl_seconds": long}),
        ),
        (
            "task_renew",
            json!({"id": id, "owner": "pc/a", "version": 1, "ttl_seconds": long}),
        ),
    ] {
        let r = call(&mut m, tool(name, args)).await;
        assert_eq!((is_error(&r), text(&r)), (true, expected.clone()), "{name}");
    }
}

/// Calls `name` on a claim that is not held and returns what follows the words that all
/// such refusals start with.
async fn why_not(m: &mut McpServer, name: &str, id: &str, owner: &str, version: i64) -> String {
    let args = if name == "note_add" {
        json!({"author":owner,"kind":"k","body":"b","task":id,"version":version})
    } else {
        json!({"id":id,"owner":owner,"version":version})
    };
    let r = call(m, tool(name, args)).await;
    assert!(is_error(&r), "{name}: {r}");
    let said = text(&r);
    let said = said.as_str().unwrap();
    let start = format!("{owner} holds no live claim on {id} at version {version}; ");
    let why = said.strip_prefix(&start);
    why.unwrap_or_else(|| panic!("{name}: {said}")).to_owned()
}

async fn claimed_for(m: &mut McpServer, id: &str, owner: &str, ttl: i64) -> Value {
    let claim = json!({"id": id, "owner": owner, "ttl_seconds": ttl});
    let r = call(m, tool("task_claim", claim)).await;
    assert!(!is_error(&r), "{r}");
    text(&r)
}

const CLAIM_TOOLS: [&str; 4] = ["task_done", "task_fail", "task_release", "note_add"];

#[tokio::test]
async fn a_refusal_says_that_the_claim_expired() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    let until = claimed_for(&mut m, &id, "pc/a", 0).await["lease_until"].clone();
    for name in CLAIM_TOOLS {
        let why = why_not(&mut m, name, &id, "pc/a", 1).await;
        assert_eq!(
            why,
            format!("its lease ended at {until}; claim the task again with task_claim"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_refusal_says_who_holds_a_task_that_was_taken_over() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    claimed_for(&mut m, &id, "pc/a", 0).await;
    claimed_for(&mut m, &id, "pc/b", 600).await;
    for name in CLAIM_TOOLS {
        let why = why_not(&mut m, name, &id, "pc/a", 1).await;
        assert_eq!(
            why,
            format!("{id} is now held by pc/b at version 2"),
            "{name}"
        );
    }
}

/// The same owner, but the claim of the new version is another one.
#[tokio::test]
async fn a_refusal_of_an_owners_old_version_does_not_take_it_for_the_new_claim() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    claimed_for(&mut m, &id, "pc/a", 0).await;
    claimed_for(&mut m, &id, "pc/a", 600).await;
    for name in CLAIM_TOOLS {
        let why = why_not(&mut m, name, &id, "pc/a", 1).await;
        let held = format!("{id} is now held by pc/a at version 2");
        assert_eq!(why, held, "{name}");
    }
    let done = json!({"id": id, "owner": "pc/a", "version": 2});
    assert!(!is_error(&call(&mut m, tool("task_done", done)).await));
    for name in CLAIM_TOOLS {
        let why = why_not(&mut m, name, &id, "pc/a", 1).await;
        assert_eq!(why, format!("{id} is already done"), "{name}");
    }
}

#[tokio::test]
async fn a_refusal_says_that_the_task_was_cancelled() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    claimed_for(&mut m, &id, "pc/a", 0).await;
    let cancel = json!({"id": id, "expected_version": 1});
    let r = call(&mut m, tool("task_cancel", cancel)).await;
    assert!(!is_error(&r), "{r}");
    for name in CLAIM_TOOLS {
        let why = why_not(&mut m, name, &id, "pc/a", 1).await;
        assert_eq!(why, format!("{id} is already cancelled"), "{name}");
    }
}

#[tokio::test]
async fn a_repeat_of_ones_own_finish_or_release_is_told_what_happened() {
    let mut m = mcp().await;
    for (end, why) in [
        ("task_done", "is already done, by this claim"),
        ("task_fail", "is already failed, by this claim"),
        ("task_release", "is open at version 2 and nobody holds it"),
    ] {
        let id = new_task(&mut m, end).await;
        claimed_for(&mut m, &id, "pc/a", 600).await;
        let args = json!({"id": id, "owner": "pc/a", "version": 1});
        assert!(!is_error(&call(&mut m, tool(end, args)).await), "{end}");
        for name in CLAIM_TOOLS {
            let said = why_not(&mut m, name, &id, "pc/a", 1).await;
            assert_eq!(said, format!("{id} {why}"), "{end}, then {name}");
        }
        let other = why_not(&mut m, end, &id, "pc/b", 1).await;
        let why = why.replace(", by this claim", "");
        assert_eq!(other, format!("{id} {why}"), "{end} by another");
    }
}

#[tokio::test]
async fn a_renewal_and_a_finish_say_how_many_notes_the_task_has_by_then() {
    let mut m = mcp().await;
    let id = new_task(&mut m, "x").await;
    assert_eq!(claimed_for(&mut m, &id, "pc/a", 600).await["notes"], 0);
    let renew = json!({"id": id, "owner": "pc/a", "version": 1, "ttl_seconds": 600});
    let r = call(&mut m, tool("task_renew", renew.clone())).await;
    assert_eq!(text(&r)["notes"], 0, "{r}");
    let correction = json!({"author":"pc/lead","kind":"decision","body":"stop","about":id});
    assert!(!is_error(&call(&mut m, tool("note_add", correction)).await));
    let r = call(&mut m, tool("task_renew", renew)).await;
    assert_eq!(text(&r)["notes"], 1, "{r}");
    let done = json!({"id": id, "owner": "pc/a", "version": 1});
    let r = call(&mut m, tool("task_done", done)).await;
    assert_eq!(text(&r), json!({"state": "done", "notes": 1}));
}

#[test]
fn the_skill_says_to_read_the_notes_when_their_number_has_grown() {
    let skill = include_str!("../../../skills/harbormaster/SKILL.md");
    assert!(skill.contains("`notes` has grown, read them with `task_notes`"));
}

#[tokio::test]
async fn the_description_of_task_claim_next_says_what_each_answer_means() {
    let mut m = mcp().await;
    let r = call(
        &mut m,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "task_claim_next")
        .unwrap();
    let said = tool["description"].as_str().unwrap();
    for part in [
        "with its brief",
        "taken_over",
        "claimed false means nothing is ready now",
        "ask again later",
    ] {
        assert!(said.contains(part), "missing {part:?}: {said}");
    }
    assert_eq!(
        tool["inputSchema"]["properties"]["repo"]["description"],
        "the repo you work in; left out, a task of any repo"
    );
}

/// The claim with a lease of 0 seconds has ended at once, so the next caller takes it over.
#[tokio::test]
async fn task_claim_next_hands_out_takes_over_and_runs_out_of_tasks_on_a_real_server() {
    let mut m = McpServer::connect(start_server().await).await.unwrap();
    let create =
        json!({"id":"t1","title":"first","repo":"web","brief":"do it","created_by":"pc/lead"});
    call(&mut m, tool("task_create", create)).await;
    let create =
        json!({"id":"t2","title":"second","repo":"web","blocked_by":["t1"],"created_by":"pc/lead"});
    call(&mut m, tool("task_create", create)).await;
    let next = |args: Value| tool("task_claim_next", args);

    let elsewhere = call(&mut m, next(json!({"owner":"pc/a","repo":"api"}))).await;
    assert_eq!(text(&elsewhere), json!({"claimed":false}));
    let got = text(&call(&mut m, next(json!({"owner":"pc/a","ttl_seconds":0}))).await);
    assert_eq!(got["claimed"], true, "{got}");
    assert_eq!(got["id"], "t1", "{got}");
    assert_eq!(got["brief"], "do it", "{got}");
    assert_eq!(got["version"], 1, "{got}");
    assert_eq!(got["taken_over"], false, "{got}");
    assert_eq!(got["notes"], 0, "{got}");

    let got = text(&call(&mut m, next(json!({"owner":"pc/b","repo":"web"}))).await);
    assert_eq!(got["id"], "t1", "{got}");
    assert_eq!(got["version"], 2, "{got}");
    assert_eq!(got["taken_over"], true, "{got}");

    let none = call(&mut m, next(json!({"owner":"pc/a"}))).await;
    assert!(!is_error(&none), "{none}");
    assert_eq!(text(&none), json!({"claimed":false}));

    let done = json!({"id":"t1","owner":"pc/b","version":got["version"]});
    let done = call(&mut m, tool("task_done", done)).await;
    assert!(!is_error(&done), "{done}");
    let got = text(&call(&mut m, next(json!({"owner":"pc/a"}))).await);
    assert_eq!(got["id"], "t2", "{got}");
    assert_eq!(got["brief"], Value::Null, "{got}");
}
