//! The reply for each path.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::board::{Board, View};
use crate::html::Html;
use crate::http::{Content, Route, Status};
use crate::listener::Reply;
use crate::page;

/// The pages about one server's tasks.
pub struct Site {
    board: Board,
    written: Mutex<Option<Written>>,
}

/// The pages about one read of the board. Each is written when the first viewer asks for
/// it, and the others get the same copy, because a page can be many MiB long.
struct Written {
    view: Arc<View>,
    /// The board and the finished tasks.
    pages: [Option<Arc<str>>; 2],
}

impl Site {
    /// Does not contact the server yet.
    pub fn new(server: SocketAddr) -> Self {
        Self {
            board: Board::new(server),
            written: Mutex::default(),
        }
    }

    pub async fn reply(&self, route: Route) -> Reply {
        let (slot, write): (_, fn(&View) -> Html) = match route {
            Route::Board => (0, page::board),
            Route::Finished => (1, page::finished),
            Route::Style => {
                return Reply {
                    status: Status::Ok,
                    content: Content::Css,
                    body: include_str!("style.css").into(),
                };
            }
        };
        let view = self.board.look().await;
        let status = match *view {
            View::Current(_) => Status::Ok,
            View::Failed { .. } => Status::Unavailable,
        };
        let mut written = self.written.lock().await;
        let written = match written.take() {
            Some(kept) if Arc::ptr_eq(&kept.view, &view) => written.insert(kept),
            _ => written.insert(Written {
                view: Arc::clone(&view),
                pages: [None, None],
            }),
        };
        let body = written.pages[slot].get_or_insert_with(|| write(&view).into_string().into());
        Reply {
            status,
            content: Content::Html,
            body: Arc::clone(body),
        }
    }
}
