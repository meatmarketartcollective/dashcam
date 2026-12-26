use dashcam::capture;
use dashcam::presets;
use dashcam::key;
use dashcam::store::{RetentionPolicy, Store};
use dashcam::web;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "dashcam", version, about = "Local flight recorder for agent sessions")]
struct Cli {
    /// Path to the dashcam timeline database (default: ~/.dashcam/timeline.db)
    #[arg(short, long, global = true)]
    db: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record a session by proxying the model API boundary
    Record {
        /// Local port to listen on (the harness points its API base URL here)
        #[arg(short, long, default_value = "8099")]
        port: u16,
        /// Real provider base URL, e.g. https://api.openai.com (overrides --provider)
        #[arg(short, long)]
        upstream: Option<String>,
        /// Provider preset instead of a URL: openai, anthropic, google, nim, openrouter, ollama, ...
        #[arg(long)]
        provider: Option<String>,
        /// Human label for the session, e.g. the harness and task
        #[arg(short, long)]
        note: Option<String>,
        /// Keep at most this many events in the timeline (oldest pruned)
        #[arg(long)]
        max_events: Option<i64>,
        /// Drop events from sessions older than this many days
        #[arg(long)]
        max_age_days: Option<i64>,
        /// Keep the timeline under this many stored bytes (oldest pruned)
        #[arg(long)]
        max_size: Option<i64>,
        /// Before retention ages hops out, append them to this JSONL file
        #[arg(long)]
        export: Option<PathBuf>,
        /// Extra redaction rules, one regex per line; built-ins always on
        #[arg(short, long)]
        rules: Option<PathBuf>,
        /// Also serve realtime agents: WebSocket passthrough port
        #[arg(long)]
        ws_port: Option<u16>,
        /// WebSocket upstream, e.g. wss://api.openai.com (pairs with --ws-port)
        #[arg(long)]
        ws_upstream: Option<String>,
    },
    /// Print shell export lines that point common harness env vars at the recorder
    Env {
        /// Local port the recorder listens on
        #[arg(short, long, default_value = "8099")]
        port: u16,
        /// Provider preset the recorder runs against (sets DASHCAM_UPSTREAM)
        #[arg(long)]
        provider: Option<String>,
        /// Real provider base URL, when not using a preset
        #[arg(short, long)]
        upstream: Option<String>,
    },
    /// Run a command with the recorder env set, recorder started and stopped for you
    Wrap {
        /// Local port the recorder listens on
        #[arg(short, long, default_value = "8099")]
        port: u16,
        /// Provider preset: openai, anthropic, google, nim, openrouter, ollama, ...
        #[arg(long)]
        provider: Option<String>,
        /// Real provider base URL, when not using a preset
        #[arg(short, long)]
        upstream: Option<String>,
        /// Human label for the session (defaults to the command name)
        #[arg(short, long)]
        note: Option<String>,
        /// Command to run, after --
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Record network metadata: which providers get called, and when
    Tap {
        /// Capture live packets (needs root or CAP_NET_RAW)
        #[arg(long)]
        live: bool,
        /// Parse an offline pcap file instead
        #[arg(long)]
        pcap: Option<PathBuf>,
        /// Human label for the session
        #[arg(short, long)]
        note: Option<String>,
        /// Keep at most this many events in the timeline (oldest pruned)
        #[arg(long)]
        max_events: Option<i64>,
        /// Drop events from sessions older than this many days
        #[arg(long)]
        max_age_days: Option<i64>,
        /// Keep the timeline under this many stored bytes (oldest pruned)
        #[arg(long)]
        max_size: Option<i64>,
        /// Before retention ages hops out, append them to this JSONL file
        #[arg(long)]
        export: Option<PathBuf>,
    },
    /// Apply retention now: keep the newest history, prune the rest
    Prune {
        /// Keep at most this many events in the timeline
        #[arg(long)]
        max_events: Option<i64>,
        /// Drop events from sessions older than this many days
        #[arg(long)]
        max_age_days: Option<i64>,
        /// Keep the timeline under this many stored bytes (oldest pruned)
        #[arg(long)]
        max_size: Option<i64>,
        /// Before retention ages hops out, append them to this JSONL file
        #[arg(long)]
        export: Option<PathBuf>,
    },
    /// Export one session's hops as JSON lines (readable plaintext)
    Export {
        /// Session id (see `dashcam timeline`)
        #[arg(short, long)]
        session: i64,
        /// Write to this file instead of stdout
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Browse the timeline in a local web page (read-only, 127.0.0.1 only)
    Serve {
        /// Local port for the viewer
        #[arg(short, long, default_value = "8098")]
        port: u16,
    },
    /// Record a file change into the session timeline (file boundary)
    Diff {
        /// File to record; a missing file with a prior snapshot records the deletion
        path: PathBuf,
        /// Session id (see `dashcam timeline`)
        #[arg(short, long)]
        session: i64,
    },
    /// List sessions and their event counts
    Timeline {
        /// Only sessions with hops from this agent (X-Dashcam-Agent or DASHCAM_AGENT_ID)
        #[arg(long)]
        agent: Option<String>,
        /// Only sessions sharing this run id (X-Dashcam-Run or DASHCAM_RUN)
        #[arg(long)]
        run: Option<String>,
    },
    /// Sum token usage recorded on model_turn hops (optionally priced from a CSV)
    Costs {
        /// Limit to one session id (default: all sessions)
        #[arg(long)]
        session: Option<i64>,
        /// Optional CSV: model,in_per_mtok,out_per_mtok, dollars per million tokens
        #[arg(long)]
        prices: Option<PathBuf>,
    },
    /// Serve the scan tools over the MCP stdio protocol (read-only)
    Mcp,
    /// Print every event of one session, oldest first
    Replay {
        /// Session id (see `dashcam timeline`)
        #[arg(short, long)]
        session: i64,
        /// Step through one hop at a time instead of dumping the session
        #[arg(short, long)]
        interactive: bool,
    },
    /// Follow a live session, printing each hop as it lands (ctrl-c to stop)
    Watch {
        /// Session id (see `dashcam timeline`)
        #[arg(short, long)]
        session: i64,
        /// Seconds between polls
        #[arg(long, default_value_t = 0.5)]
        interval: f64,
    },
    /// Walk the timeline and report any hop that will not decrypt with the current key
    Verify,
    /// Scan the timeline for redaction leaks: secret-shaped text that should have been scrubbed
    Audit {
        /// Extra redaction rules, one regex per line; built-ins always on
        #[arg(short, long)]
        rules: Option<PathBuf>,
    },
    /// Compare two sessions' tool-call sequences to spot a changed path
    DiffSessions {
        /// First session id (see `dashcam timeline`)
        #[arg(short = 'a')]
        a: i64,
        /// Second session id
        #[arg(short = 'b')]
        b: i64,
    },
    /// Browse the timeline in a terminal UI
    Tui {
        /// Path to the timeline database (default: ~/.dashcam/timeline.db)
        #[arg(long)]
        db: Option<std::path::PathBuf>,
        /// Prices CSV (model,in,out; dollars per 1M tokens) for dollar costs
        #[arg(long)]
        prices: Option<String>,
    },
    /// Browse the timeline in a desktop window (built with --features gui)
    #[cfg(feature = "gui")]
    Gui {
        /// Path to the timeline database (default: ~/.dashcam/timeline.db)
        #[arg(long)]
        db: Option<std::path::PathBuf>,
        /// Prices CSV (model,in,out; dollars per 1M tokens) for dollar costs
        #[arg(long)]
        prices: Option<String>,
    },
}

mod tui;
#[cfg(feature = "gui")]
mod gui;

fn resolve_prices(prices: Option<String>) -> Vec<dashcam::usage::PriceRow> {
    let text = match prices {
        Some(p) => match std::fs::read_to_string(&p) {
            Ok(t) => Some(t),
            Err(e) => { eprintln!("prices: {e}"); std::process::exit(2); }
        },
        None => std::env::var("DASHCAM_PRICES").ok().and_then(|p| std::fs::read_to_string(p).ok()),
    };
    text.map(|t| dashcam::usage::parse_prices(&t)).unwrap_or_default()
}

fn default_db() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let mut p = PathBuf::from(home);
        p.push(".dashcam");
        p.push("timeline.db");
        return p;
    }
    PathBuf::from("timeline.db")
}

fn open_store(db_path: &std::path::Path) -> Store {
    let mut key_path = db_path.to_path_buf();
    key_path.set_file_name("key");
    let hex = key::load_or_create(&key_path).expect("load or create timeline key");
    Store::open(db_path, Some(&hex)).expect("open timeline db")
}

fn main() {
    let cli = Cli::parse();
    let db_path = cli.db.unwrap_or_else(default_db);

    match cli.command {
#[cfg(feature = "gui")]
        Command::Gui { db, prices } => {
            let db_path = db.unwrap_or_else(default_db);
            let price_rows = resolve_prices(prices);
            if let Err(e) = gui::run(db_path, price_rows) {
                eprintln!("gui: {e}");
                std::process::exit(2);
            }
        }
        Command::Tui { db, prices } => {
            let db_path = db.unwrap_or_else(default_db);
            let price_rows = resolve_prices(prices);
            if let Err(e) = tui::run(db_path, price_rows) {
                eprintln!("tui: {e}");
                std::process::exit(2);
            }
        }
        Command::Record { port, upstream, provider, note, max_events, max_age_days, max_size, export, rules, ws_port, ws_upstream } => {
            let upstream = match presets::resolve(upstream.as_deref(), provider.as_deref()) {
                Ok(b) => b,
                Err(e) => { eprintln!("{e}"); std::process::exit(2); }
            };
            let store = Arc::new(open_store(&db_path));
            let id = store.new_session(note.as_deref()).expect("create session");
            println!("session {id} recording on http://127.0.0.1:{port} -> {upstream}");
            println!(
                "point the harness's API base URL at http://127.0.0.1:{port} (plain HTTP to localhost; dashcam makes the secure connection outward)"
            );
            let running = Arc::new(AtomicBool::new(true));
            let retention = RetentionPolicy {
                max_events,
                max_age_days,
                max_size_bytes: max_size,
                export_path: export.clone(),
            };
            let redactor = match &rules {
                Some(path) => dashcam::redact::Redactor::load(path),
                None => dashcam::redact::Redactor::builtin(),
            };
            if let Some(ws_port) = ws_port {
                let ws_upstream = ws_upstream.unwrap_or_else(|| presets::ws_of(&upstream));
                println!("websocket passthrough on ws://127.0.0.1:{ws_port} -> {ws_upstream}");
                let ws_store = Arc::clone(&store);
                let ws_running = Arc::clone(&running);
                std::thread::spawn(move || {
                    let retention = RetentionPolicy {
                        max_events,
                        max_age_days,
                        max_size_bytes: max_size,
                        export_path: export,
                    };
                    let redactor = match &rules {
                        Some(path) => dashcam::redact::Redactor::load(path),
                        None => dashcam::redact::Redactor::builtin(),
                    };
                    if let Err(e) = dashcam::ws::serve(
                        ws_store,
                        dashcam::ws::WsConfig {
                            port: ws_port,
                            upstream: ws_upstream,
                            session: id,
                            retention: Some(retention),
                            redactor,
                        },
                        ws_running,
                    ) {
                        eprintln!("ws passthrough stopped: {e}");
                        std::process::exit(1);
                    }
                });
            }
            if let Err(e) = capture::serve(
                store,
                capture::ProxyConfig { port, upstream, session: id, retention: Some(retention), redactor },
                running,
            ) {
                eprintln!("capture stopped: {e}");
                std::process::exit(1);
            }
        }
        Command::Env { port, provider, upstream } => {
            let base = match presets::resolve(upstream.as_deref(), provider.as_deref()) {
                Ok(b) => b,
                Err(e) => { eprintln!("{e}"); std::process::exit(2); }
            };
            for line in presets::env_lines(port, &base) {
                println!("{line}");
            }
        }
        Command::Wrap { port, provider, upstream, note, command } => {
            let base = match presets::resolve(upstream.as_deref(), provider.as_deref()) {
                Ok(b) => b,
                Err(e) => { eprintln!("{e}"); std::process::exit(2); }
            };
            let exe = std::env::current_exe().expect("locate dashcam binary");
            let port_arg = port.to_string();
            let note = note.unwrap_or_else(|| command[0].clone());
            let mut recorder = std::process::Command::new(&exe)
                .args(["record", "--port", &port_arg, "--upstream", &base, "--note", &note])
                .spawn()
                .expect("start dashcam record");
            std::thread::sleep(std::time::Duration::from_millis(400));
            if let Ok(Some(status)) = recorder.try_wait() {
                eprintln!("recorder failed to start (exit {})", status.code().unwrap_or(-1));
                std::process::exit(2);
            }
            let mut child = match std::process::Command::new(&command[0])
                .args(&command[1..])
                .envs(presets::env_pairs(port, &base))
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("failed to start {}: {e}", command[0]);
                    let _ = recorder.kill();
                    let _ = recorder.wait();
                    std::process::exit(2);
                }
            };
            let status = child.wait().expect("wait for command");
            let _ = recorder.kill();
            let _ = recorder.wait();
            std::process::exit(status.code().unwrap_or(1));
        }
        Command::Tap { live, pcap, note, max_events, max_age_days, max_size, export } => {
            let store = Arc::new(open_store(&db_path));
            let id = store.new_session(note.as_deref()).expect("create session");
            let retention = RetentionPolicy {
                max_events,
                max_age_days,
                max_size_bytes: max_size,
                export_path: export,
            };
            let cfg = dashcam::tap::TapConfig {
                live,
                pcap,
                session: id,
                retention: Some(retention),
                redactor: dashcam::redact::Redactor::builtin(),
            };
            if let Err(e) = dashcam::tap::run(store, cfg) {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        Command::Prune { max_events, max_age_days, max_size, export } => {
            let store = open_store(&db_path);
            let policy = RetentionPolicy {
                max_events,
                max_age_days,
                max_size_bytes: max_size,
                export_path: export,
            };
            let (events, sessions) = store.prune(&policy).expect("prune timeline");
            println!("pruned {events} events, {sessions} emptied sessions");
        }
        Command::Serve { port } => {
            let store = Arc::new(open_store(&db_path));
            println!("viewing http://127.0.0.1:{port}");
            let running = Arc::new(AtomicBool::new(true));
            if let Err(e) = web::serve(store, web::WebConfig { port }, running) {
                eprintln!("viewer stopped: {e}");
                std::process::exit(1);
            }
        }
        Command::Diff { path, session } => {
            let store = open_store(&db_path);
            match dashcam::filediff::record(&store, session, &path) {
                Ok(out) => {
                    if out.changed {
                        println!("{}", out.summary);
                    } else {
                        println!("{} (unchanged, nothing recorded)", path.display());
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Command::Watch { session, interval } => {
            let store = open_store(&db_path);
            let exists = store
                .sessions()
                .expect("list sessions")
                .iter()
                .any(|(id, _, _, _)| *id == session);
            if !exists {
                eprintln!("no session {session}");
                std::process::exit(1);
            }
            let existing = store.events(session).expect("read session");
            for e in &existing {
                println!("{}", dashcam::watch::render_line(e));
            }
            let mut last_seq = existing.last().map(|e| e.seq).unwrap_or(0);
            println!("watching session {session} (ctrl-c to stop)");
            let gap = std::time::Duration::from_secs_f64(interval.max(0.1));
            loop {
                std::thread::sleep(gap);
                match dashcam::watch::poll_once(&store, session, last_seq) {
                    Ok(events) => {
                        for e in events {
                            println!("{}", dashcam::watch::render_line(&e));
                            last_seq = e.seq;
                        }
                    }
                    Err(e) => {
                        eprintln!("watch: {e}");
                        std::process::exit(1);
                    }
                }
            }
        }
        Command::Verify => {
            let store = open_store(&db_path);
            match store.verify() {
                Ok(report) => {
                    if !report.encrypted {
                        println!(
                            "plaintext store (no key): nothing to decrypt, {} hops on file",
                            report.checked
                        );
                    } else if report.failed.is_empty() {
                        println!(
                            "ok: every encrypted field decrypts ({} hops checked)",
                            report.checked
                        );
                    } else {
                        println!(
                            "{} of {} hops will not decrypt with this key:",
                            report.failed.len(),
                            report.checked
                        );
                        for f in &report.failed {
                            println!("  session {} seq {} ({})", f.session_id, f.seq, f.field);
                        }
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("verify: {e}");
                    std::process::exit(1);
                }
            }
        }
        Command::Audit { rules } => {
            let store = open_store(&db_path);
            let redactor = match rules {
                Some(path) => dashcam::redact::Redactor::load(&path),
                None => dashcam::redact::Redactor::builtin(),
            };
            match store.audit(&redactor) {
                Ok(report) => {
                    if report.leaks.is_empty() {
                        println!(
                            "clean: {} hops scanned, no scrub-shaped secrets found",
                            report.scanned
                        );
                        if report.undecryptable > 0 {
                            println!(
                                "{} fields could not be decrypted and were skipped (run dashcam verify)",
                                report.undecryptable
                            );
                        }
                    } else {
                        println!(
                            "{} leak(s) across {} hops scanned:",
                            report.leaks.len(),
                            report.scanned
                        );
                        for l in &report.leaks {
                            println!(
                                "  session {} seq {} ({}): {}",
                                l.session_id, l.seq, l.field, l.preview
                            );
                        }
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("audit: {e}");
                    std::process::exit(1);
                }
            }
        }
        Command::DiffSessions { a, b } => {
            let store = open_store(&db_path);
            match (store.tool_call_names(a), store.tool_call_names(b)) {
                (Ok(ac), Ok(bc)) => {
                    let names_a: Vec<String> = ac.into_iter().map(|(_, n)| n).collect();
                    let names_b: Vec<String> = bc.into_iter().map(|(_, n)| n).collect();
                    let diff = dashcam::compare::diff_tool_sequences(&names_a, &names_b);
                    println!(
                        "session {a}: {} tool calls, session {b}: {} tool calls, {} aligned",
                        diff.a_calls, diff.b_calls, diff.common
                    );
                    match diff.first_divergence {
                        None => println!("same path: every call lines up"),
                        Some((ia, ib)) => {
                            println!(
                                "first divergence: session {a} step {} / session {b} step {}",
                                ia + 1,
                                ib + 1
                            );
                            for (step, name) in &diff.only_in_a {
                                println!("  only in {a}: step {} {name}", step + 1);
                            }
                            for (step, name) in &diff.only_in_b {
                                println!("  only in {b}: step {} {name}", step + 1);
                            }
                        }
                    }
                }
                (Err(e), _) | (_, Err(e)) => {
                    eprintln!("diff: {e}");
                    std::process::exit(1);
                }
            }
        }
        Command::Timeline { agent, run } => {
            let store = open_store(&db_path);
            let sessions = if agent.is_none() && run.is_none() {
                store.sessions().expect("list sessions")
            } else if run.is_none() {
                store
                    .sessions_with_tag("agent", agent.as_deref().expect("agent"))
                    .expect("filter sessions")
            } else if agent.is_none() {
                store
                    .sessions_with_tag("run", run.as_deref().expect("run"))
                    .expect("filter sessions")
            } else {
                eprintln!("pass --agent or --run, not both");
                std::process::exit(2);
            };
            for (id, started, note, events) in sessions {
                println!("{id}\t{started}\t{events}\t{}", note.unwrap_or_default());
            }
        }
        Command::Costs { session, prices } => {
            let store = open_store(&db_path);
            let price_rows = match &prices {
                Some(p) => match std::fs::read_to_string(p) {
                    Ok(text) => dashcam::usage::parse_prices(&text),
                    Err(e) => { eprintln!("prices: {e}"); std::process::exit(2); }
                },
                None => Vec::new(),
            };
            let sessions: Vec<i64> = match session {
                Some(id) => vec![id],
                None => store.sessions().expect("list sessions").into_iter().map(|(id, _, _, _)| id).collect(),
            };
            let mut total_prompt: u64 = 0;
            let mut total_completion: u64 = 0;
            let mut total_cost = 0.0f64;
            let mut any = false;
            for sid in sessions {
                let events = match store.events(sid) { Ok(e) => e, Err(_) => continue };
                let mut agg: std::collections::BTreeMap<String, (u64, u64, u64)> = std::collections::BTreeMap::new();
                for ev in events {
                    if ev.kind != dashcam::event::EventKind::ModelTurn { continue; }
                    let Ok(p) = serde_json::from_str::<serde_json::Value>(&ev.payload) else { continue };
                    let Some(u) = p.get("usage") else { continue };
                    let model = u.get("model").and_then(|m| m.as_str()).unwrap_or("").to_string();
                    if model.is_empty() { continue; }
                    let pt = u.get("prompt_tokens").and_then(|t| t.as_u64()).unwrap_or(0);
                    let ct = u.get("completion_tokens").and_then(|t| t.as_u64()).unwrap_or(0);
                    let e = agg.entry(model.clone()).or_insert((0, 0, 0));
                    e.0 += 1;
                    e.1 += pt;
                    e.2 += ct;
                }
                if agg.is_empty() { continue; }
                println!("session {sid}");
                for (model, (turns, pt, ct)) in agg {
                    any = true;
                    total_prompt += pt;
                    total_completion += ct;
                    match dashcam::usage::price_of(&price_rows, &model) {
                        Some((pin, pout)) => {
                            let cost = pt as f64 / 1e6 * pin + ct as f64 / 1e6 * pout;
                            total_cost += cost;
                            println!("  {model}\t{turns} turns\t{pt} in\t{ct} out\t${cost:.4}");
                        }
                        None => println!("  {model}\t{turns} turns\t{pt} in\t{ct} out\t(no price)"),
                    }
                }
            }
            if any {
                if price_rows.is_empty() {
                    println!("total\t{total_prompt} in\t{total_completion} out\t(pass --prices model,in,out for dollar estimates)");
                } else {
                    println!("total\t{total_prompt} in\t{total_completion} out\t${total_cost:.4}");
                }
            } else {
                println!("no token usage recorded on model_turn hops yet");
            }
        }
        Command::Export { session, out } => {
            let store = open_store(&db_path);
            let result = match &out {
                Some(path) => {
                    let mut opts = std::fs::OpenOptions::new();
                    opts.write(true).create(true).truncate(true);
                    #[cfg(unix)]
                    opts.mode(0o600);
                    opts
                        .open(path)
                    .map_err(|e| format!("{}: {e}", path.display()))
                    .and_then(|mut f| store.export_session(session, &mut f))
                },
                None => store.export_session(session, &mut std::io::stdout()),
            };
            if let Err(e) = result {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        Command::Mcp => {
            let store = Arc::new(open_store(&db_path));
            if let Err(e) = dashcam::mcp::run(store) {
                eprintln!("mcp stopped: {e}");
                std::process::exit(1);
            }
        }
        Command::Replay { session, interactive } => {
            let store = open_store(&db_path);
            let events = store.events(session).expect("read events");
            if !interactive {
                for e in events {
                    println!("[{}] {:?} {}", e.ts, e.kind, e.summary);
                    if e.payload.len() > 2 && e.payload != "{}" {
                        println!("    {}", e.payload);
                    }
                }
                return;
            }
            if events.is_empty() {
                println!("session {session} has no hops");
                return;
            }
            let mut r = dashcam::replay::Replay::new(events);
            println!("{}", r.render_current());
            let stdin = std::io::stdin();
            loop {
                print!(
                    "[{}/{}] enter=next b=back f=first l=last q=quit > ",
                    r.position() + 1,
                    r.len()
                );
                let _ = std::io::stdout().flush();
                let mut line = String::new();
                match stdin.read_line(&mut line) {
                    Ok(0) => break, // EOF: stop cleanly
                    Ok(_) => {}
                    Err(_) => break,
                }
                match line.trim() {
                    "" => {
                        if !r.next() {
                            println!("(last hop)");
                        } else {
                            println!("{}", r.render_current());
                        }
                    }
                    "b" => {
                        if !r.back() {
                            println!("(first hop)");
                        } else {
                            println!("{}", r.render_current());
                        }
                    }
                    "f" => {
                        r.first();
                        println!("{}", r.render_current());
                    }
                    "l" => {
                        r.last();
                        println!("{}", r.render_current());
                    }
                    "q" => break,
                    "?" | "help" => println!("enter=next, b=back, f=first, l=last, q=quit"),
                    _ => println!("enter=next, b=back, f=first, l=last, q=quit"),
                }
            }
        }
    }
}
