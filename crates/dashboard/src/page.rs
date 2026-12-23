//! The pages. There is one, and it is empty: nothing is read from the server yet.

use crate::http::{Content, Route, Status};
use crate::listener::Reply;

const EMPTY: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>harbormaster</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
<h1>harbormaster</h1>
<p>This page does not read the board yet, so it shows no tasks.</p>
</body>
</html>
"#;

pub fn reply(route: Route) -> Reply {
    let (content, body) = match route {
        Route::Board | Route::Finished => (Content::Html, EMPTY),
        Route::Style => (Content::Css, include_str!("style.css")),
    };
    Reply {
        status: Status::Ok,
        content,
        body: body.into(),
    }
}
