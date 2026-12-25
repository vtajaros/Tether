use serde_json::{Map, Value};
use std::path::PathBuf;

use crate::client;
use crate::daemon;
use crate::db::{PomodoroStatus, TaskRecord, TodoListRecord};
use crate::parser::{
    format_duration_human, parse_duration_str, parse_input, parse_signed_duration_str,
};
use crate::paths::{now_epoch_ms, AppPaths};
use crate::protocol::{CountdownSnapshot, PomodoroSnapshot, SnapshotPayload, TimerSnapshot};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = r#"tether — offline-first timer, reminder, Pomodoro, and todo daemon & CLI

USAGE:
  tether [GLOBAL OPTIONS] <COMMAND> [ARGS...]

GLOBAL OPTIONS:
  --socket <PATH>   Override Unix socket path (env: TETHER_SOCKET_PATH)
  --db <PATH>       Override SQLite database path (env: TETHER_DB_PATH)
  --config <PATH>   Override config.toml path (env: TETHER_CONFIG_PATH)
  -h, --help        Show this help message
  -V, --version     Show version

COMMANDS:
  daemon                                      Run the Tether background daemon
  parse "<text>"                              Parse natural-language text locally (JSON output)
  quick "<text>" [--json]                     Create timer/reminder or start Pomodoro via daemon
  timer add <duration> [--label "..."] [--reminder] [--json]
  timer pause|resume|reset|dismiss|delete <id> [--json]
  timer adjust <id> <+1m|-1m|+5m> [--json]
  timer snooze <id> [5m] [--json]
  timer list [--json]
  countdown add <date [time]> <label> [--json]
  countdown list|delete|hide|unhide-all [...] [--json]
  pomo start [--profile <name>] [--task <id>] [--json]
  pomo pause|resume|skip|stop [--json]
  pomo profile [name] [--json]                List profiles or switch active profile
  pomo link <task_id|none> [--json]           Link or unlink a task to Pomodoro
  pomo status [--json]
  task add "<title>" [--list <slug>] [--priority 0..3] [--pomos <n>] [--notes "..."] [--json]
  task toggle|done <id> [--json]
  task delete <id> [--json]
  task list [--list <slug>] [--all] [--json]
  list add "<name>" [--json]
  list ls [--json]
  dnd [on|off|toggle] [--json]
  focus [on|off|toggle] [--json]              Toggle Focus Mode & website blocking
  block <add|rm|toggle|list|status> [args]    Manage blocked websites for Focus/Pomodoro
  alert test [timer|reminder|pomodoro] [--json]
  status [--json]                             Show daemon status, timers, and Pomodoro
  watch                                       Stream raw NDJSON events from the daemon
"#;

pub fn run(raw_args: &[String]) -> Result<(), String> {
    let mut db_override: Option<PathBuf> = None;
    let mut config_override: Option<PathBuf> = None;
    let mut socket_override: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();

    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--db" => {
                i += 1;
                let val = raw_args
                    .get(i)
                    .ok_or_else(|| "missing value for --db".to_string())?;
                db_override = Some(PathBuf::from(val));
            }
            "--config" => {
                i += 1;
                let val = raw_args
                    .get(i)
                    .ok_or_else(|| "missing value for --config".to_string())?;
                config_override = Some(PathBuf::from(val));
            }
            "--socket" => {
                i += 1;
                let val = raw_args
                    .get(i)
                    .ok_or_else(|| "missing value for --socket".to_string())?;
                socket_override = Some(PathBuf::from(val));
            }
            "-h" | "--help" if rest.is_empty() => {
                print!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" if rest.is_empty() => {
                println!("tether {VERSION}");
                return Ok(());
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }

    if rest.is_empty() {
        print!("{USAGE}");
        return Ok(());
    }

    let paths = AppPaths::resolve(db_override, config_override, socket_override);

    match rest[0].as_str() {
        "daemon" => daemon::run_daemon(&paths),
        "parse" => cmd_parse(&rest[1..]),
        "quick" => cmd_quick(&paths, &rest[1..]),
        "timer" => cmd_timer(&paths, &rest[1..]),
        "countdown" | "cd" => cmd_countdown(&paths, &rest[1..]),
        "pomo" | "pomodoro" => cmd_pomo(&paths, &rest[1..]),
        "task" | "todo" => cmd_task(&paths, &rest[1..]),
        "list" => cmd_list(&paths, &rest[1..]),
        "dnd" => cmd_dnd(&paths, &rest[1..]),
        "focus" => cmd_focus(&paths, &rest[1..]),
        "block" | "blocker" => cmd_block(&paths, &rest[1..]),
        "alert" => cmd_alert(&paths, &rest[1..]),
        "status" => cmd_status(&paths, &rest[1..]),
        "watch" => client::watch_stream(&paths.socket_path),
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown subcommand '{other}' (try `tether --help`)")),
    }
}

fn cmd_parse(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: tether parse \"<text>\"".to_string());
    }
    let text = args.join(" ");
    let now_ms = now_epoch_ms();
    let res = parse_input(&text, now_ms)?;
    let out = serde_json::to_string_pretty(&res)
        .map_err(|e| format!("failed to serialize parse result: {e}"))?;
    println!("{out}");
    Ok(())
}

fn cmd_quick(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut parts = Vec::new();
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else {
            parts.push(a.as_str());
        }
    }
    if parts.is_empty() {
        return Err("usage: tether quick \"<text>\"".to_string());
    }
    let text = parts.join(" ");
    let mut fields = Map::new();
    fields.insert("text".to_string(), Value::String(text));
    let data = client::send_request(&paths.socket_path, "quick", fields)?;

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else {
        let preview = data
            .get("preview")
            .and_then(Value::as_str)
            .unwrap_or("Started");
        if let Some(id) = data
            .get("timer")
            .and_then(|t| t.get("id"))
            .and_then(Value::as_str)
        {
            println!("{preview} [{}]", short_id(id));
        } else {
            println!("{preview}");
        }
    }
    Ok(())
}

fn cmd_timer(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: tether timer <add|pause|resume|adjust|reset|snooze|dismiss|delete|list>".to_string());
    }

    match args[0].as_str() {
        "add" => cmd_timer_add(paths, &args[1..]),
        "pause" => cmd_timer_id_op(paths, "timer.pause", "Paused", &args[1..]),
        "resume" => cmd_timer_id_op(paths, "timer.resume", "Resumed", &args[1..]),
        "reset" => cmd_timer_id_op(paths, "timer.reset", "Reset", &args[1..]),
        "dismiss" => cmd_timer_id_op(paths, "timer.dismiss", "Dismissed", &args[1..]),
        "delete" => cmd_timer_delete(paths, &args[1..]),
        "adjust" => cmd_timer_adjust(paths, &args[1..]),
        "snooze" => cmd_timer_snooze(paths, &args[1..]),
        "list" => cmd_timer_list(paths, &args[1..]),
        other => Err(format!("unknown timer subcommand '{other}'")),
    }
}

fn cmd_timer_add(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut label = String::new();
    let mut is_reminder = false;
    let mut json_mode = false;
    let mut duration_parts: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--label" | "-l" => {
                i += 1;
                label = args
                    .get(i)
                    .ok_or_else(|| "missing value for --label".to_string())?
                    .clone();
            }
            "--reminder" | "-r" => {
                is_reminder = true;
            }
            "--json" => {
                json_mode = true;
            }
            other => duration_parts.push(other),
        }
        i += 1;
    }

    if duration_parts.is_empty() {
        return Err(
            "usage: tether timer add <duration> [--label \"...\"] [--reminder]".to_string(),
        );
    }

    let duration_str = duration_parts.join(" ");
    let duration_ms = parse_duration_str(&duration_str)?;

    let mut fields = Map::new();
    fields.insert(
        "kind".to_string(),
        Value::String(if is_reminder { "reminder" } else { "timer" }.to_string()),
    );
    fields.insert("duration_ms".to_string(), Value::Number(duration_ms.into()));
    fields.insert("label".to_string(), Value::String(label));

    let data = client::send_request(&paths.socket_path, "timer.add", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(timer_val) = data.get("timer") {
        if let Ok(t) = serde_json::from_value::<TimerSnapshot>(timer_val.clone()) {
            print_timer_action("Started", &t);
        } else {
            println!("Started");
        }
    }
    Ok(())
}

fn cmd_timer_id_op(
    paths: &AppPaths,
    op: &str,
    verb: &str,
    args: &[String],
) -> Result<(), String> {
    let mut json_mode = false;
    let mut id: Option<String> = None;

    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if id.is_none() {
            id = Some(a.clone());
        } else {
            return Err(format!("unexpected extra argument '{a}'"));
        }
    }

    let id = id.ok_or_else(|| {
        format!(
            "usage: tether timer {} <id>",
            op.trim_start_matches("timer.")
        )
    })?;
    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));

    let data = client::send_request(&paths.socket_path, op, fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(timer_val) = data.get("timer") {
        if let Ok(t) = serde_json::from_value::<TimerSnapshot>(timer_val.clone()) {
            print_timer_action(verb, &t);
        } else {
            println!("{verb}");
        }
    }
    Ok(())
}

fn cmd_timer_delete(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut id: Option<String> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if id.is_none() {
            id = Some(a.clone());
        } else {
            return Err(format!("unexpected extra argument '{a}'"));
        }
    }
    let id = id.ok_or_else(|| "usage: tether timer delete <id>".to_string())?;
    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));

    let data = client::send_request(&paths.socket_path, "timer.delete", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else {
        let deleted_id = data.get("id").and_then(Value::as_str).unwrap_or("");
        println!("Deleted [{}]", short_id(deleted_id));
    }
    Ok(())
}

fn cmd_timer_adjust(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut positional: Vec<&str> = Vec::new();
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else {
            positional.push(a.as_str());
        }
    }
    if positional.len() < 2 {
        return Err("usage: tether timer adjust <id> <+1m|-1m|+5m>".to_string());
    }
    let id = positional[0].to_string();
    let delta_str = positional[1..].join(" ");
    let delta_ms = parse_signed_duration_str(&delta_str)?;

    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));
    fields.insert("delta_ms".to_string(), Value::Number(delta_ms.into()));

    let data = client::send_request(&paths.socket_path, "timer.adjust", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(timer_val) = data.get("timer") {
        if let Ok(t) = serde_json::from_value::<TimerSnapshot>(timer_val.clone()) {
            print_timer_action("Adjusted", &t);
        }
    }
    Ok(())
}

fn cmd_timer_snooze(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut positional: Vec<&str> = Vec::new();
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else {
            positional.push(a.as_str());
        }
    }
    if positional.is_empty() {
        return Err("usage: tether timer snooze <id> [5m]".to_string());
    }
    let id = positional[0].to_string();
    let duration_ms = if positional.len() >= 2 {
        parse_duration_str(&positional[1..].join(" "))?
    } else {
        5 * 60 * 1000
    };

    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));
    fields.insert("duration_ms".to_string(), Value::Number(duration_ms.into()));

    let data = client::send_request(&paths.socket_path, "timer.snooze", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(timer_val) = data.get("timer") {
        if let Ok(t) = serde_json::from_value::<TimerSnapshot>(timer_val.clone()) {
            print_timer_action("Snoozed", &t);
        }
    }
    Ok(())
}

fn cmd_timer_list(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");
    let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
    if json_mode {
        let timers = data.get("timers").cloned().unwrap_or(Value::Array(vec![]));
        println!("{}", serde_json::to_string_pretty(&timers).unwrap_or_default());
        return Ok(());
    }
    let snap: SnapshotPayload = serde_json::from_value(data)
        .map_err(|e| format!("failed to decode snapshot: {e}"))?;
    print_timer_table(&snap.timers);
    Ok(())
}

// -----------------------------------------------------------------------------
// Pomodoro CLI
// -----------------------------------------------------------------------------

fn cmd_pomo(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return cmd_pomo_status(paths, &[]);
    }
    match args[0].as_str() {
        "start" => cmd_pomo_start(paths, &args[1..]),
        "pause" => cmd_pomo_simple(paths, "pomo.pause", &args[1..]),
        "resume" => cmd_pomo_simple(paths, "pomo.resume", &args[1..]),
        "skip" => cmd_pomo_simple(paths, "pomo.skip", &args[1..]),
        "stop" | "reset" => cmd_pomo_simple(paths, "pomo.stop", &args[1..]),
        "extend" => cmd_pomo_simple(paths, "pomo.extend", &args[1..]),
        "break" => cmd_pomo_simple(paths, "pomo.take_break", &args[1..]),
        "profile" | "profiles" => cmd_pomo_profile(paths, &args[1..]),
        "link" => cmd_pomo_link(paths, &args[1..]),
        "status" => cmd_pomo_status(paths, &args[1..]),
        other => Err(format!("unknown pomo subcommand '{other}'")),
    }
}

fn cmd_pomo_start(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut profile: Option<String> = None;
    let mut task_id: Option<String> = None;
    let mut json_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--profile" | "-p" => {
                i += 1;
                profile = Some(
                    args.get(i)
                        .ok_or_else(|| "missing value for --profile".to_string())?
                        .clone(),
                );
            }
            "--task" | "-t" => {
                i += 1;
                task_id = Some(
                    args.get(i)
                        .ok_or_else(|| "missing value for --task".to_string())?
                        .clone(),
                );
            }
            "--json" => json_mode = true,
            other if profile.is_none() => profile = Some(other.to_string()),
            other => return Err(format!("unexpected argument '{other}'")),
        }
        i += 1;
    }

    let mut fields = Map::new();
    if let Some(p) = profile {
        fields.insert("profile".to_string(), Value::String(p));
    }
    if let Some(t) = task_id {
        fields.insert("task_id".to_string(), Value::String(t));
    }

    let data = client::send_request(&paths.socket_path, "pomo.start", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(val) = data.get("pomodoro") {
        if let Ok(p) = serde_json::from_value::<PomodoroSnapshot>(val.clone()) {
            print_pomo_line(&p);
        }
    }
    Ok(())
}

fn cmd_pomo_simple(paths: &AppPaths, op: &str, args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");
    let data = client::send_request(&paths.socket_path, op, Map::new())?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(val) = data.get("pomodoro") {
        if let Ok(p) = serde_json::from_value::<PomodoroSnapshot>(val.clone()) {
            print_pomo_line(&p);
        }
    }
    Ok(())
}

fn cmd_pomo_profile(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut name: Option<String> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if name.is_none() {
            name = Some(a.clone());
        }
    }

    if let Some(profile) = name {
        let mut fields = Map::new();
        fields.insert("profile".to_string(), Value::String(profile));
        let data = client::send_request(&paths.socket_path, "pomo.profile.set", fields)?;
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
        } else if let Some(val) = data.get("pomodoro") {
            if let Ok(p) = serde_json::from_value::<PomodoroSnapshot>(val.clone()) {
                print_pomo_line(&p);
            }
        }
    } else {
        let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
        if json_mode {
            let profs = data
                .get("pomodoro_profiles")
                .cloned()
                .unwrap_or(Value::Array(vec![]));
            println!("{}", serde_json::to_string_pretty(&profs).unwrap_or_default());
        } else {
            let snap: SnapshotPayload = serde_json::from_value(data)
                .map_err(|e| format!("failed to decode snapshot: {e}"))?;
            for p in &snap.pomodoro_profiles {
                let marker = if p.id == snap.pomodoro.profile_id {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{marker} {:12} {}/{}/{} min x{}",
                    p.name,
                    p.focus_sec / 60,
                    p.short_break_sec / 60,
                    p.long_break_sec / 60,
                    p.cycles_before_long
                );
            }
        }
    }
    Ok(())
}

fn cmd_pomo_link(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut task_id: Option<String> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if task_id.is_none() {
            task_id = Some(a.clone());
        }
    }
    let tid = task_id.ok_or_else(|| "usage: tether pomo link <task_id|none>".to_string())?;
    let mut fields = Map::new();
    if tid != "none" {
        fields.insert("task_id".to_string(), Value::String(tid));
    }
    let data = client::send_request(&paths.socket_path, "pomo.link_task", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Some(val) = data.get("pomodoro") {
        if let Ok(p) = serde_json::from_value::<PomodoroSnapshot>(val.clone()) {
            print_pomo_line(&p);
        }
    }
    Ok(())
}

fn cmd_pomo_status(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");
    let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
    if json_mode {
        let pomo = data.get("pomodoro").cloned().unwrap_or(Value::Null);
        println!("{}", serde_json::to_string_pretty(&pomo).unwrap_or_default());
        return Ok(());
    }
    let snap: SnapshotPayload = serde_json::from_value(data)
        .map_err(|e| format!("failed to decode snapshot: {e}"))?;
    print_pomo_line(&snap.pomodoro);
    Ok(())
}

// -----------------------------------------------------------------------------
// Todo Lists & Tasks CLI
// -----------------------------------------------------------------------------

fn cmd_list(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() || args[0] == "ls" || args[0] == "list" {
        let json_mode = args.iter().any(|a| a == "--json");
        let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
        if json_mode {
            let lists = data
                .get("todo_lists")
                .cloned()
                .unwrap_or(Value::Array(vec![]));
            println!("{}", serde_json::to_string_pretty(&lists).unwrap_or_default());
        } else {
            let snap: SnapshotPayload = serde_json::from_value(data)
                .map_err(|e| format!("failed to decode snapshot: {e}"))?;
            for l in &snap.todo_lists {
                println!("[{}] {:16} ({})", short_id(&l.id), l.name, l.slug);
            }
        }
        return Ok(());
    }
    match args[0].as_str() {
        "add" => {
            let mut json_mode = false;
            let mut name_parts = Vec::new();
            for a in &args[1..] {
                if a == "--json" {
                    json_mode = true;
                } else {
                    name_parts.push(a.as_str());
                }
            }
            if name_parts.is_empty() {
                return Err("usage: tether list add \"<name>\"".to_string());
            }
            let mut fields = Map::new();
            fields.insert("name".to_string(), Value::String(name_parts.join(" ")));
            let data = client::send_request(&paths.socket_path, "list.add", fields)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else if let Ok(l) =
                serde_json::from_value::<TodoListRecord>(data["list"].clone())
            {
                println!("Created list [{}] {} ({})", short_id(&l.id), l.name, l.slug);
            }
            Ok(())
        }
        "delete" => {
            let mut json_mode = false;
            let mut id: Option<String> = None;
            for a in &args[1..] {
                if a == "--json" {
                    json_mode = true;
                } else if id.is_none() {
                    id = Some(a.clone());
                }
            }
            let id = id.ok_or_else(|| "usage: tether list delete <id|slug>".to_string())?;
            let mut fields = Map::new();
            fields.insert("id".to_string(), Value::String(id));
            let data = client::send_request(&paths.socket_path, "list.delete", fields)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                println!("Deleted list");
            }
            Ok(())
        }
        other => Err(format!("unknown list subcommand '{other}'")),
    }
}

fn cmd_task(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return cmd_task_list(paths, &[]);
    }
    match args[0].as_str() {
        "add" => cmd_task_add(paths, &args[1..]),
        "toggle" | "done" => cmd_task_toggle(paths, &args[1..]),
        "delete" | "rm" => cmd_task_delete(paths, &args[1..]),
        "list" | "ls" => cmd_task_list(paths, &args[1..]),
        other => Err(format!("unknown task subcommand '{other}'")),
    }
}

fn cmd_task_add(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut list_id: Option<String> = None;
    let mut notes = String::new();
    let mut priority: i64 = 0;
    let mut estimated_pomos: i64 = 0;
    let mut json_mode = false;
    let mut title_parts: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--list" | "-l" => {
                i += 1;
                list_id = Some(
                    args.get(i)
                        .ok_or_else(|| "missing value for --list".to_string())?
                        .clone(),
                );
            }
            "--notes" | "-n" => {
                i += 1;
                notes = args
                    .get(i)
                    .ok_or_else(|| "missing value for --notes".to_string())?
                    .clone();
            }
            "--priority" | "-p" => {
                i += 1;
                let s = args
                    .get(i)
                    .ok_or_else(|| "missing value for --priority".to_string())?;
                priority = s.parse().map_err(|_| format!("invalid priority '{s}'"))?;
            }
            "--pomos" => {
                i += 1;
                let s = args
                    .get(i)
                    .ok_or_else(|| "missing value for --pomos".to_string())?;
                estimated_pomos = s.parse().map_err(|_| format!("invalid pomos '{s}'"))?;
            }
            "--json" => json_mode = true,
            other => title_parts.push(other),
        }
        i += 1;
    }

    if title_parts.is_empty() {
        return Err("usage: tether task add \"<title>\" [--list <slug>] [--priority 0..3] [--pomos <n>]".to_string());
    }

    let mut fields = Map::new();
    fields.insert("title".to_string(), Value::String(title_parts.join(" ")));
    if let Some(l) = list_id {
        fields.insert("list_id".to_string(), Value::String(l));
    }
    if !notes.is_empty() {
        fields.insert("notes".to_string(), Value::String(notes));
    }
    fields.insert("priority".to_string(), Value::Number(priority.into()));
    fields.insert(
        "estimated_pomos".to_string(),
        Value::Number(estimated_pomos.into()),
    );

    let data = client::send_request(&paths.socket_path, "task.add", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Ok(t) = serde_json::from_value::<TaskRecord>(data["task"].clone()) {
        println!("Added task [{}] {}", short_id(&t.id), t.title);
    }
    Ok(())
}

fn cmd_task_toggle(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut id: Option<String> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if id.is_none() {
            id = Some(a.clone());
        }
    }
    let id = id.ok_or_else(|| "usage: tether task toggle <id>".to_string())?;
    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));
    let data = client::send_request(&paths.socket_path, "task.toggle", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else if let Ok(t) = serde_json::from_value::<TaskRecord>(data["task"].clone()) {
        let mark = if t.completed { "[x]" } else { "[ ]" };
        println!("{mark} [{}] {}", short_id(&t.id), t.title);
    }
    Ok(())
}

fn cmd_task_delete(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut id: Option<String> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if id.is_none() {
            id = Some(a.clone());
        }
    }
    let id = id.ok_or_else(|| "usage: tether task delete <id>".to_string())?;
    let mut fields = Map::new();
    fields.insert("id".to_string(), Value::String(id));
    let data = client::send_request(&paths.socket_path, "task.delete", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else {
        println!(
            "Deleted task [{}]",
            short_id(data["id"].as_str().unwrap_or(""))
        );
    }
    Ok(())
}

fn cmd_task_list(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut list_filter: Option<String> = None;
    let mut show_all = false;
    let mut json_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--list" | "-l" => {
                i += 1;
                list_filter = Some(
                    args.get(i)
                        .ok_or_else(|| "missing value for --list".to_string())?
                        .clone(),
                );
            }
            "--all" | "-a" => show_all = true,
            "--json" => json_mode = true,
            _ => {}
        }
        i += 1;
    }

    let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
    let snap: SnapshotPayload = serde_json::from_value(data)
        .map_err(|e| format!("failed to decode snapshot: {e}"))?;

    let target_list_id = list_filter.as_deref().and_then(|lf| {
        snap.todo_lists
            .iter()
            .find(|l| l.slug == lf || l.id == lf)
            .map(|l| l.id.clone())
    });

    let tasks: Vec<&TaskRecord> = snap
        .tasks
        .iter()
        .filter(|t| show_all || !t.completed)
        .filter(|t| target_list_id.as_ref().map(|lid| &t.list_id == lid).unwrap_or(true))
        .collect();

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&tasks).unwrap_or_default());
        return Ok(());
    }

    if tasks.is_empty() {
        println!("No tasks.");
        return Ok(());
    }
    for t in tasks {
        let mark = if t.completed { "[x]" } else { "[ ]" };
        let pomos = if t.estimated_pomos > 0 || t.completed_pomos > 0 {
            format!(" ({}/{})", t.completed_pomos, t.estimated_pomos)
        } else {
            String::new()
        };
        println!("{mark} [{}] P{} {}{pomos}", short_id(&t.id), t.priority, t.title);
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// DND, Alerts & Status
// -----------------------------------------------------------------------------

fn cmd_dnd(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut mode: Option<&str> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if mode.is_none() {
            mode = Some(a.as_str());
        }
    }

    let target = match mode {
        Some("on") | Some("true") | Some("1") => Some(true),
        Some("off") | Some("false") | Some("0") => Some(false),
        Some("toggle") => {
            let snap = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
            let current = snap["dnd"].as_bool().unwrap_or(false);
            Some(!current)
        }
        None => None,
        Some(other) => return Err(format!("invalid dnd mode '{other}' (expected on|off|toggle)")),
    };

    if let Some(dnd) = target {
        let mut fields = Map::new();
        fields.insert("dnd".to_string(), Value::Bool(dnd));
        let data = client::send_request(&paths.socket_path, "client.set_dnd", fields)?;
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
        } else {
            println!("DND: {}", if dnd { "on" } else { "off" });
        }
    } else {
        let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
        let dnd = data["dnd"].as_bool().unwrap_or(false);
        if json_mode {
            println!("{}", serde_json::json!({ "dnd": dnd }));
        } else {
            println!("DND: {}", if dnd { "on" } else { "off" });
        }
    }
    Ok(())
}

fn cmd_focus(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut mode: Option<&str> = None;
    for a in args {
        if a == "--json" {
            json_mode = true;
        } else if mode.is_none() {
            mode = Some(a.as_str());
        }
    }

    let data = match mode {
        Some("on") | Some("true") | Some("1") => {
            let mut f = Map::new();
            f.insert("enabled".to_string(), Value::Bool(true));
            client::send_request(&paths.socket_path, "focus.set", f)?
        }
        Some("off") | Some("false") | Some("0") => {
            let mut f = Map::new();
            f.insert("enabled".to_string(), Value::Bool(false));
            client::send_request(&paths.socket_path, "focus.set", f)?
        }
        Some("toggle") => client::send_request(&paths.socket_path, "focus.toggle", Map::new())?,
        None => client::send_request(&paths.socket_path, "snapshot", Map::new())?,
        Some(other) => {
            return Err(format!(
                "invalid focus mode '{other}' (expected on|off|toggle)"
            ));
        }
    };

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else {
        let on = data["focus_mode"].as_bool().unwrap_or(false);
        let active = data["blocker"]["active"].as_bool().unwrap_or(false);
        println!(
            "Focus Mode: {} (website blocker: {})",
            if on { "on" } else { "off" },
            if active { "active" } else { "idle" }
        );
    }
    Ok(())
}

fn cmd_block(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: tether block <add|rm|toggle|list|status> [domains...]".to_string());
    }
    let mut json_mode = false;
    let mut rest: Vec<String> = Vec::new();
    for a in &args[1..] {
        if a == "--json" {
            json_mode = true;
        } else {
            rest.push(a.clone());
        }
    }

    match args[0].as_str() {
        "add" => {
            if rest.is_empty() {
                return Err("usage: tether block add <domain...>".to_string());
            }
            let mut f = Map::new();
            f.insert(
                "domains".to_string(),
                Value::Array(rest.into_iter().map(Value::String).collect()),
            );
            let data = client::send_request(&paths.socket_path, "blocker.add", f)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                println!("Updated blocked sites.");
            }
            Ok(())
        }
        "rm" | "remove" | "del" => {
            if rest.is_empty() {
                return Err("usage: tether block rm <domain...>".to_string());
            }
            let mut f = Map::new();
            f.insert(
                "domains".to_string(),
                Value::Array(rest.into_iter().map(Value::String).collect()),
            );
            let data = client::send_request(&paths.socket_path, "blocker.remove", f)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                println!("Removed blocked sites.");
            }
            Ok(())
        }
        "list" | "ls" => {
            let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
            let snap: SnapshotPayload = serde_json::from_value(data)
                .map_err(|e| format!("failed to decode snapshot: {e}"))?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&snap.blocker).unwrap_or_default()
                );
                return Ok(());
            }
            if snap.blocker.sites.is_empty() {
                println!("No blocked sites configured.");
                return Ok(());
            }
            for s in &snap.blocker.sites {
                println!("[{}] {}", if s.enabled { "on " } else { "off" }, s.domain);
            }
            Ok(())
        }
        "status" => {
            let data = client::send_request(&paths.socket_path, "blocker.status", Map::new())?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                let b = &data["blocker"];
                println!(
                    "Blocker: active={}, helper_ready={}",
                    b["active"].as_bool().unwrap_or(false),
                    b["helper_ready"].as_bool().unwrap_or(false)
                );
            }
            Ok(())
        }
        other => Err(format!("unknown block subcommand '{other}'")),
    }
}

fn cmd_alert(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) != Some("test") {
        return Err("usage: tether alert test [timer|reminder|pomodoro] [--json]".to_string());
    }
    let mut json_mode = false;
    let mut kind = "timer".to_string();
    for a in &args[1..] {
        if a == "--json" {
            json_mode = true;
        } else {
            kind = a.clone();
        }
    }
    let mut fields = Map::new();
    fields.insert("kind".to_string(), Value::String(kind));
    let data = client::send_request(&paths.socket_path, "alert.test", fields)?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
    } else {
        println!(
            "Alert dispatched (visual_only={}, sound={}, notify={}, away={}, away_hook={})",
            data["visual_only"].as_bool().unwrap_or(false),
            data["sound_played"].as_bool().unwrap_or(false),
            data["notification_sent"].as_bool().unwrap_or(false),
            data["away_detected"].as_bool().unwrap_or(false),
            data["away_hook_triggered"].as_bool().unwrap_or(false),
        );
    }
    Ok(())
}

fn cmd_status(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");
    let data = client::send_request(&paths.socket_path, "snapshot", Map::new())?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
        return Ok(());
    }
    let snap: SnapshotPayload = serde_json::from_value(data)
        .map_err(|e| format!("failed to decode snapshot: {e}"))?;
    println!(
        "tether daemon: online (protocol v{}, dnd: {}, focus: {}, blocker: {}, active timers: {}, open tasks: {})",
        snap.protocol,
        if snap.dnd { "on" } else { "off" },
        if snap.focus_mode { "on" } else { "off" },
        if snap.blocker.active {
            format!("active ({})", snap.blocker.sites.iter().filter(|s| s.enabled).count())
        } else if snap.blocker.helper_ready {
            "armed".to_string()
        } else {
            "setup required".to_string()
        },
        snap.timers.len(),
        snap.tasks.iter().filter(|t| !t.completed).count()
    );
    print_pomo_line(&snap.pomodoro);
    if !snap.timers.is_empty() {
        print_timer_table(&snap.timers);
    }
    if !snap.countdowns.is_empty() {
        println!("countdowns ({}):", snap.countdowns.len());
        print_countdown_table(&snap.countdowns, snap.server_time_ms);
    }
    Ok(())
}

fn cmd_countdown(paths: &AppPaths, args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err(
            "usage: tether countdown <add|list|delete|hide|unhide-all> [args]".to_string(),
        );
    }
    match args[0].as_str() {
        "add" => {
            let mut json_mode = false;
            let mut parts = Vec::new();
            for a in &args[1..] {
                if a == "--json" {
                    json_mode = true;
                } else {
                    parts.push(a.as_str());
                }
            }
            if parts.is_empty() {
                return Err("usage: tether countdown add <date [time]> <label>".to_string());
            }
            let text = format!("/cd {}", parts.join(" "));
            let mut fields = Map::new();
            fields.insert("text".to_string(), Value::String(text));
            let data = client::send_request(&paths.socket_path, "quick", fields)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                let preview = data
                    .get("preview")
                    .and_then(Value::as_str)
                    .unwrap_or("Added countdown");
                println!("{preview}");
            }
            Ok(())
        }
        "list" | "ls" => {
            let json_mode = args[1..].iter().any(|a| a == "--json");
            let data = client::send_request(&paths.socket_path, "countdown.list", Map::new())?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                let list: Vec<CountdownSnapshot> = data
                    .get("countdowns")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let now_ms = data
                    .get("server_time_ms")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(now_epoch_ms);
                print_countdown_table(&list, now_ms);
            }
            Ok(())
        }
        "delete" | "rm" => {
            let mut json_mode = false;
            let mut query_parts = Vec::new();
            for a in &args[1..] {
                if a == "--json" {
                    json_mode = true;
                } else {
                    query_parts.push(a.as_str());
                }
            }
            let id = query_parts.join(" ");
            if id.is_empty() {
                return Err("usage: tether countdown delete <id|label>".to_string());
            }
            let mut fields = Map::new();
            fields.insert("id".to_string(), Value::String(id));
            let data = client::send_request(&paths.socket_path, "countdown.delete", fields)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                println!("Deleted countdown");
            }
            Ok(())
        }
        "hide" => {
            let mut json_mode = false;
            let mut key_parts = Vec::new();
            for a in &args[1..] {
                if a == "--json" {
                    json_mode = true;
                } else {
                    key_parts.push(a.as_str());
                }
            }
            let id = key_parts.join(" ");
            if id.is_empty() {
                return Err("usage: tether countdown hide <event_key>".to_string());
            }
            let mut fields = Map::new();
            fields.insert("id".to_string(), Value::String(id));
            let data = client::send_request(&paths.socket_path, "countdown.hide", fields)?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                println!("Hidden calendar countdown");
            }
            Ok(())
        }
        "unhide-all" | "unhide" => {
            let json_mode = args[1..].iter().any(|a| a == "--json");
            let data =
                client::send_request(&paths.socket_path, "countdown.unhide_all", Map::new())?;
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&data).unwrap_or_default());
            } else {
                let n = data.get("restored").and_then(Value::as_u64).unwrap_or(0);
                println!("Restored {n} hidden calendar countdown(s)");
            }
            Ok(())
        }
        other => Err(format!("unknown countdown subcommand '{other}'")),
    }
}

fn format_countdown_remaining(c: &CountdownSnapshot, now_ms: i64) -> String {
    let diff_ms = c.target_at_ms - now_ms;
    if diff_ms <= 0 {
        return if c.has_time {
            "Now".to_string()
        } else {
            "Today".to_string()
        };
    }
    let total_mins = diff_ms / 60_000;
    if total_mins == 0 {
        return "<1m".to_string();
    }
    let days = total_mins / (24 * 60);
    let hours = (total_mins % (24 * 60)) / 60;
    let mins = total_mins % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

fn print_countdown_table(countdowns: &[CountdownSnapshot], now_ms: i64) {
    if countdowns.is_empty() {
        println!("No upcoming countdowns.");
        return;
    }
    for c in countdowns {
        let src = match c.source {
            crate::protocol::CountdownSource::Calendar => "cal",
            crate::protocol::CountdownSource::Custom => "custom",
        };
        let rem = format_countdown_remaining(c, now_ms);
        println!(
            "[{:6}] {:14} {:18} {}",
            src, rem, c.date_label, c.label
        );
    }
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn print_pomo_line(p: &PomodoroSnapshot) {
    let task_suffix = p
        .linked_task_title
        .as_deref()
        .map(|t| format!(" — {t}"))
        .unwrap_or_default();
    let timing = match p.status {
        PomodoroStatus::Idle => format!("ready ({})", format_duration_human(p.remaining_ms)),
        PomodoroStatus::Running => format!("{} left", format_duration_human(p.remaining_ms)),
        PomodoroStatus::Paused => format!("{} paused", format_duration_human(p.remaining_ms)),
        PomodoroStatus::AwaitingNext => {
            format!("next ready ({})", format_duration_human(p.remaining_ms))
        }
    };
    println!(
        "pomodoro [{}]: {} ({}, cycle {}/{}, {}) | today: {} focus ({}){task_suffix}",
        p.profile_name,
        p.phase.as_str(),
        p.status.as_str(),
        p.cycle_index,
        p.cycles_before_long,
        timing,
        p.completed_focus_today,
        format_duration_human(p.focus_seconds_today * 1000)
    );
}

fn print_timer_action(verb: &str, t: &TimerSnapshot) {
    let label = if t.label.is_empty() {
        String::new()
    } else {
        format!(" — {}", t.label)
    };
    let timing = match t.state {
        crate::db::TimerState::Fired => {
            format!("overdue {}", format_duration_human(t.overdue_ms))
        }
        crate::db::TimerState::Dismissed | crate::db::TimerState::Cancelled => {
            t.state.as_str().to_string()
        }
        _ => format_duration_human(t.remaining_ms),
    };
    println!(
        "{verb} {} [{}] ({}, {}){label}",
        t.kind.as_str(),
        short_id(&t.id),
        t.state.as_str(),
        timing
    );
}

fn print_timer_table(timers: &[TimerSnapshot]) {
    if timers.is_empty() {
        println!("No active timers or reminders.");
        return;
    }
    for t in timers {
        let timing = match t.state {
            crate::db::TimerState::Fired => {
                format!("fired {} ago", format_duration_human(t.overdue_ms))
            }
            crate::db::TimerState::Running => {
                format!("{} left", format_duration_human(t.remaining_ms))
            }
            crate::db::TimerState::Paused => {
                format!("{} paused", format_duration_human(t.remaining_ms))
            }
            _ => t.state.as_str().to_string(),
        };
        let label = if t.label.is_empty() {
            "(untitled)"
        } else {
            t.label.as_str()
        };
        println!(
            "[{}] {:8} {:7} {:18} {}",
            short_id(&t.id),
            t.kind.as_str(),
            t.state.as_str(),
            timing,
            label
        );
    }
}
