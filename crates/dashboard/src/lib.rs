//! The parts of a view-only page of a harbormaster server's tasks that need no
//! network: reading a browser's request, writing HTML and sorting the tasks.

pub mod html;
pub mod http;
pub mod rules;
