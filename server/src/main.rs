use dw_sync::db;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  dw-sync serve [--db path] [--listen 127.0.0.1:8787] [--trust-proxy] [--quota-mb N]
  dw-sync invite <user> [--db path]
  dw-sync devices <user> [--db path]
  dw-sync revoke <device_id> [--db path]
  dw-sync deluser <user> [--db path]
  dw-sync email <user> [<address>] [--db path]   shows, sets, or with '-' clears the control code address
  dw-sync grant <device_id> [--db path]          lets a device control the others for 24 h, no code
  dw-sync ungrant <device_id> [--db path]
serve reads DW_SYNC_SMTP (smtps://user:pass@host:465) and DW_SYNC_MAIL_FROM to mail the control codes.";

struct Args {
    cmd: String,
    positional: Vec<String>,
    db: PathBuf,
    listen: SocketAddr,
    trust_proxy: bool,
    quota_mb: i64,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().ok_or("missing command")?;
    let mut a = Args {
        cmd,
        positional: Vec::new(),
        // DW_SYNC_DB lets admin commands in a container find the database without --db.
        db: std::env::var_os("DW_SYNC_DB").map_or_else(|| PathBuf::from("dw-sync.db"), PathBuf::from),
        listen: "127.0.0.1:8787".parse().expect("default listen address"),
        trust_proxy: false,
        quota_mb: 2048,
    };
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--db" => a.db = PathBuf::from(value("--db")?),
            "--listen" => a.listen = value("--listen")?.parse().map_err(|e| format!("--listen: {e}"))?,
            "--trust-proxy" => a.trust_proxy = true,
            "--quota-mb" => {
                a.quota_mb = value("--quota-mb")?
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("--quota-mb: positive integer expected")?
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => a.positional.push(arg),
        }
    }
    Ok(a)
}

fn fmt_time(t: i64) -> String {
    // UTC, YYYY-MM-DD HH:MM (civil-from-days algorithm).
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}Z", secs / 3600, secs % 3600 / 60)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}

fn run(a: Args) -> Result<(), String> {
    let one = |what: &str| -> Result<String, String> {
        match a.positional.as_slice() {
            [x] => Ok(x.clone()),
            _ => Err(format!("{} expects exactly one <{what}>", a.cmd)),
        }
    };
    let mut conn = db::open(&a.db).map_err(|e| format!("cannot open {}: {e}", a.db.display()))?;
    match a.cmd.as_str() {
        "serve" => {
            if !a.positional.is_empty() {
                return Err("serve takes no positional argument".into());
            }
            let mailer = dw_sync::mail::Smtp::from_env()?.map(|m| std::sync::Arc::new(m) as std::sync::Arc<dyn dw_sync::mail::Mailer>);
            let mail = if mailer.is_some() { "on" } else { "off" };
            let state = dw_sync::new_state_with_mailer(conn, a.quota_mb * 1024 * 1024, a.trust_proxy, mailer);
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(async {
                let listener = tokio::net::TcpListener::bind(a.listen)
                    .await
                    .map_err(|e| format!("bind {}: {e}", a.listen))?;
                println!(
                    "dw-sync listening on {} (db {}, quota {} MiB, trust-proxy {}, mail {mail})",
                    a.listen,
                    a.db.display(),
                    a.quota_mb,
                    a.trust_proxy
                );
                dw_sync::serve(listener, state, shutdown_signal()).await.map_err(|e| e.to_string())
            })
        }
        "invite" => {
            let user = one("user")?;
            let code = db::create_invite(&conn, &user)?;
            println!(
                "invite code for '{}' (single use, valid 7 days):\n{code}",
                user.trim().to_ascii_lowercase()
            );
            Ok(())
        }
        "devices" => {
            let devs = db::list_devices(&conn, &one("user")?).map_err(|e| e.to_string())?;
            if devs.is_empty() {
                println!("no device");
            }
            for d in devs {
                println!(
                    "{}  created {}  last seen {}  {}",
                    d.id,
                    fmt_time(d.created),
                    fmt_time(d.last_seen),
                    d.name
                );
            }
            Ok(())
        }
        "revoke" => {
            if !db::revoke_device(&conn, &one("device_id")?).map_err(|e| e.to_string())? {
                return Err("no such device".into());
            }
            println!("device revoked");
            Ok(())
        }
        "deluser" => {
            if !db::delete_user(&mut conn, &one("user")?).map_err(|e| e.to_string())? {
                return Err("no such user".into());
            }
            println!("user deleted with all devices, conversations and chunks");
            Ok(())
        }
        "email" => match a.positional.as_slice() {
            [user] => {
                match db::get_email(&conn, user).map_err(|e| e.to_string())? {
                    Some(e) => println!("{e}"),
                    None => println!("no address: this user cannot get control codes"),
                }
                Ok(())
            }
            [user, address] => {
                let address = (address != "-").then_some(address.as_str());
                db::set_email(&conn, user, address)?;
                println!("{}", address.map_or("address cleared".to_string(), |e| format!("control codes go to {e}")));
                Ok(())
            }
            _ => Err("email expects <user> [<address>]".into()),
        },
        "grant" => {
            let until = db::grant_device(&conn, &one("device_id")?)?;
            println!("control granted until {}", fmt_time(until));
            Ok(())
        }
        "ungrant" => {
            if !db::ungrant_device(&conn, &one("device_id")?).map_err(|e| e.to_string())? {
                return Err("this device has no control grant".into());
            }
            println!("control grant ended");
            Ok(())
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn main() -> ExitCode {
    match parse_args().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}
