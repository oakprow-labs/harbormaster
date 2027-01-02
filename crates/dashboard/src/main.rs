use std::io;
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;

use harbormaster_dashboard::listener::{Limits, Listener};
use harbormaster_dashboard::site::Site;

const USAGE: &str = "usage: harbormaster-dashboard <server ip:port> <127.0.0.1:port>";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let [server, listen] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let addresses = address(server, "the first argument")
        .and_then(|server| Ok((server, address(listen, "the second argument")?)));
    let (server, listen) = match addresses {
        Ok(addresses) => addresses,
        Err(e) => {
            eprintln!("harbormaster-dashboard: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = run(server, listen).await {
        eprintln!("harbormaster-dashboard: cannot listen on {listen}: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// An address, not a name: DNS must not decide where the page listens or what it reads.
fn address(arg: &str, place: &str) -> Result<SocketAddr, String> {
    arg.parse().map_err(|_| {
        let given = match may_be_quoted(arg) {
            true => format!("{arg:?}"),
            false => place.into(),
        };
        format!("{given} is not an address with a port, such as 127.0.0.1:7878")
    })
}

/// Only an IP address, a port, or one of them after `localhost` or an IP address, so that
/// no database URL and no part of a password with another character is shown.
fn may_be_quoted(arg: &str) -> bool {
    let ip = |text: &str| text.parse::<IpAddr>().is_ok();
    let port =
        |text: &str| text.bytes().all(|byte| byte.is_ascii_digit()) && text.parse::<u16>().is_ok();
    ip(arg)
        || port(arg)
        || arg
            .rsplit_once(':')
            .is_some_and(|(host, number)| (host == "localhost" || ip(host)) && port(number))
}

async fn run(server: SocketAddr, listen: SocketAddr) -> io::Result<()> {
    let listener = Listener::bind(listen, Limits::default()).await?;
    eprintln!(
        "harbormaster-dashboard listening on http://{}/",
        listener.local_addr()
    );
    let site = Arc::new(Site::new(server));
    listener
        .serve(move |route| {
            let site = Arc::clone(&site);
            async move { site.reply(route).await }
        })
        .await;
    Ok(())
}
