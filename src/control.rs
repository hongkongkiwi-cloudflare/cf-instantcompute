//! Coordinator operations. Read-only sessions can use a dedicated viewer token.
use super::*;
use crossterm::event::{self, Event, KeyCode};
use ratatui::{
    layout::Constraint::*,
    style::{Color, Stylize},
    widgets::{Row, Table},
};

#[derive(clap::ValueEnum, Clone, Copy)]
pub enum Operation {
    Pause,
    Resume,
    Drain,
}
fn fetch(cli: &Cli, client: &Client, action: &str) -> Result<Value> {
    let origin = reqwest::Url::parse(cli.coordinator.as_deref().context("set IC_COORDINATOR")?)?;
    ensure!(
        origin.scheme() == "https" && origin.username().is_empty() && origin.password().is_none(),
        "expected an HTTPS coordinator"
    );
    let key = if action.is_empty() {
        env::var("IC_VIEWER_TOKEN").or_else(|_| env::var("IC_ADMIN_TOKEN"))
    } else {
        env::var("IC_ADMIN_TOKEN")
    }
    .context("missing coordinator credential")?;
    ensure!(key.len() >= 32, "invalid coordinator credential");
    Ok(client
        .post(origin.join("/admin")?)
        .bearer_auth(key)
        .header("X-IC-Action", action)
        .send()?
        .error_for_status()?
        .json()?)
}
pub fn change(cli: &Cli, client: &Client, op: Operation, account: Option<&str>) -> Result<i32> {
    let mut action = match op {
        Operation::Resume => "resume",
        Operation::Pause | Operation::Drain => "pause",
    }
    .to_owned();
    if let Some(a) = account {
        ensure!(valid_label(a), "invalid account");
        action.push('/');
        action.push_str(a);
    }
    let mut d = fetch(cli, client, &action)?;
    if matches!(op, Operation::Drain) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3600);
        while d["jobs"]
            .as_array()
            .context("missing jobs")?
            .iter()
            .any(|j| {
                account.is_none_or(|a| j["account"] == a)
                    && j["phase"] != "done"
                    && j["phase"] != "waiting"
            })
        {
            ensure!(
                std::time::Instant::now() < deadline,
                "drain timed out, admissions remain paused"
            );
            std::thread::sleep(Duration::from_secs(10));
            d = fetch(cli, client, "")?;
        }
    }
    println!(
        "{}",
        json!({"paused":d["paused"],"paused_accounts":d["paused_accounts"]})
    );
    Ok(0)
}
pub fn jobs(cli: &Cli, client: &Client, watch: bool) -> Result<i32> {
    let mut data = fetch(cli, client, "")?;
    if !watch {
        println!("{}", data["jobs"]);
        return Ok(0);
    }
    let mut terminal = ratatui::try_init()?;
    let result = (|| -> Result<i32> {
        loop {
            let jobs = data["jobs"].as_array().context("missing jobs")?;
            let rows = jobs.iter().rev().map(|j| {
                Row::new(
                    ["id", "repo", "label", "account", "phase", "result"]
                        .map(|k| j[k].as_str().unwrap_or("-").to_owned()),
                )
            });
            let title = format!(
                "InstantCompute   {} jobs   {}   {} cents reserved   q to quit",
                jobs.len(),
                if data["paused"] == true {
                    "PAUSED"
                } else {
                    "OPEN"
                },
                data["spend"]["used"].as_u64().unwrap_or(0)
            );
            let table = Table::new(
                rows,
                [
                    Length(17),
                    Percentage(28),
                    Percentage(28),
                    Length(14),
                    Length(10),
                    Length(12),
                ],
            )
            .header(
                Row::new([
                    "Runner",
                    "Repository",
                    "Label",
                    "Account",
                    "Phase",
                    "Result",
                ])
                .fg(Color::Cyan)
                .bold(),
            )
            .block(ratatui::widgets::Block::bordered().title(title));
            terminal.draw(|f| f.render_widget(table, f.area()))?;
            if event::poll(Duration::from_secs(10))? {
                if let Event::Key(k) = event::read()?
                    && matches!(
                        k.code,
                        KeyCode::Char('q') | KeyCode::Esc | KeyCode::Char('c')
                    )
                {
                    break;
                }
                continue;
            }
            data = fetch(cli, client, "")?;
        }
        Ok(0)
    })();
    ratatui::restore();
    result
}
