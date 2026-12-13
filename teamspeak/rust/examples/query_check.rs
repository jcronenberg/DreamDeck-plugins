//! Lists who's online through the server query, then prints live events for a while:
//! `query_check <address> [login] [password] [watch seconds] [refresh seconds]`.

use std::time::Duration;

use dreamdeck_teamspeak::query::{QueryConfig, QueryConnection};
use dreamdeck_teamspeak::session::Snapshot;

fn print_tree(snapshot: &Snapshot) {
    println!("server: {}", snapshot.server_name);
    for channel in &snapshot.channels {
        let indent = "  ".repeat(channel.depth as usize);
        println!("{indent}{} (#{})", channel.name, channel.id);
        for client in snapshot.clients.iter().filter(|c| c.channel == channel.id) {
            println!(
                "{indent}  - {} [muted {} deaf {} away {} tp {}]",
                client.name,
                client.input_muted,
                client.output_muted,
                client.away,
                client.talk_power
            );
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let watch = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    let refresh = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(30);
    let config = QueryConfig::new(&arg(0), 10011, &arg(1), &arg(2))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "usage: query_check <address> [login] [password] [watch seconds] [refresh seconds]"
            )
        })?
        .with_refresh(Duration::from_secs(refresh));
    let (mut connection, snapshot) = QueryConnection::open(&config).await?;
    print_tree(&snapshot);

    let start = std::time::Instant::now();
    let watching = async {
        loop {
            let wake = connection.wait().await?;
            if let Some(update) = connection.handle(wake).await? {
                for notice in &update.notices {
                    println!("NOTICE: {notice}");
                }
                let muted: Vec<&str> = update
                    .snapshot
                    .clients
                    .iter()
                    .filter(|c| c.input_muted)
                    .map(|c| c.name.as_str())
                    .collect();
                println!(
                    "UPDATE at {:.1} s: {} clients, mic muted: {muted:?}",
                    start.elapsed().as_secs_f32(),
                    update.snapshot.clients.len()
                );
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    if let Ok(result) = tokio::time::timeout(Duration::from_secs(watch), watching).await {
        result?;
    }
    Ok(())
}
