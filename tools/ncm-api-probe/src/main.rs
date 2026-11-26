use std::{env, fmt::Display, future::Future, process::ExitCode, time::Duration};

use ncm_api_rs::{Query, create_client};
use serde_json::{Map, Value, json};
use tokio::time::timeout;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let mut client = create_client(None);
    let mut report = Map::new();
    let mut failed = false;

    match timed(client.register_anonimous(&Query::new())).await {
        Ok(response) => {
            let token = cookie(&response.cookie, "MUSIC_A");
            if let Some(token) = &token {
                client.set_anonymous_token(token.clone());
            }
            report.insert(
                "anonymous".into(),
                json!({
                    "ok": true,
                    "status": response.status,
                    "token": token.is_some(),
                }),
            );
        }
        Err(error) => {
            failed = true;
            report.insert("anonymous".into(), json!({"ok": false, "error": error}));
        }
    }

    let search_query = Query::new()
        .param("keywords", &args.query)
        .param("type", "1")
        .param("limit", "5");
    let search = timed(client.cloudsearch(&search_query)).await;
    let mut first_id = None;
    match search {
        Ok(response) => {
            let songs = response
                .body
                .get("result")
                .and_then(|value| value.get("songs"))
                .and_then(Value::as_array);
            let count = songs.map_or(0, Vec::len);
            first_id = songs
                .and_then(|songs| songs.first())
                .and_then(|song| song.get("id"))
                .and_then(Value::as_i64);
            report.insert(
                "search".into(),
                json!({"ok": true, "status": response.status, "songs": count}),
            );
        }
        Err(error) => {
            failed = true;
            report.insert("search".into(), json!({"ok": false, "error": error}));
        }
    }

    if let Some(id) = first_id {
        let lyric_query = Query::new().param("id", &id.to_string());
        match timed(client.lyric(&lyric_query)).await {
            Ok(response) => {
                let bytes = response
                    .body
                    .get("lrc")
                    .and_then(|value| value.get("lyric"))
                    .and_then(Value::as_str)
                    .map_or(0, str::len);
                report.insert(
                    "lyric".into(),
                    json!({"ok": true, "status": response.status, "bytes": bytes}),
                );
            }
            Err(error) => {
                report.insert("lyric".into(), json!({"ok": false, "error": error}));
            }
        }

        let url_query = Query::new()
            .param("id", &id.to_string())
            .param("level", "standard");
        let v1 = timed(client.song_url_v1(&url_query)).await;
        let v1_report = match &v1 {
            Ok(response) => json!({"ok": true, "status": response.status}),
            Err(error) => json!({"ok": false, "error": error}),
        };
        report.insert("stream_v1".into(), v1_report);

        match timed(client.song_url(&Query::new().param("id", &id.to_string()))).await {
            Ok(response) => {
                let item = response
                    .body
                    .get("data")
                    .and_then(Value::as_array)
                    .and_then(|data| data.first());
                let url = item
                    .and_then(|item| item.get("url"))
                    .and_then(Value::as_str)
                    .is_some_and(|url| !url.is_empty());
                report.insert(
                    "stream".into(),
                    json!({
                        "ok": url,
                        "status": response.status,
                        "url": url,
                        "type": item.and_then(|item| item.get("type")).and_then(Value::as_str),
                        "br": item.and_then(|item| item.get("br")),
                    }),
                );
                if !url {
                    failed = true;
                }
            }
            Err(error) => {
                failed = true;
                report.insert("stream".into(), json!({"ok": false, "error": error}));
            }
        }
    } else {
        failed = true;
        report.insert(
            "lyric".into(),
            json!({"ok": false, "error": "search returned no song"}),
        );
        report.insert(
            "stream".into(),
            json!({"ok": false, "error": "search returned no song"}),
        );
    }

    match timed(client.recommend_songs(&Query::new())).await {
        Ok(response) => {
            let songs = response
                .body
                .get("data")
                .and_then(|value| value.get("dailySongs"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            report.insert(
                "daily".into(),
                json!({"ok": true, "status": response.status, "songs": songs}),
            );
        }
        Err(error) => {
            failed = true;
            report.insert("daily".into(), json!({"ok": false, "error": error}));
        }
    }

    if args.skip_qr {
        report.insert("qr".into(), json!({"skipped": true}));
    } else {
        match timed(client.login_qr_key(&Query::new())).await {
            Ok(response) => {
                let key = response
                    .body
                    .get("unikey")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        response
                            .body
                            .get("data")
                            .and_then(|data| data.get("unikey"))
                            .and_then(Value::as_str)
                    });
                let mut qr = Map::new();
                qr.insert(
                    "key".into(),
                    json!({"ok": true, "status": response.status, "present": key.is_some()}),
                );
                if let Some(key) = key {
                    match timed(client.login_qr_create(&Query::new().param("key", key))).await {
                        Ok(created) => {
                            qr.insert("create".into(), json!({
                                "ok": true,
                                "status": created.status,
                                "url": created.body.get("data").and_then(|data| data.get("qrurl")).and_then(Value::as_str).is_some(),
                            }));
                        }
                        Err(error) => {
                            qr.insert("create".into(), json!({"ok": false, "error": error}));
                        }
                    }
                    match timed(client.login_qr_check(&Query::new().param("key", key))).await {
                        Ok(checked) => {
                            qr.insert(
                                "poll".into(),
                                json!({
                                    "ok": true,
                                    "status": checked.status,
                                    "code": checked.body.get("code"),
                                }),
                            );
                        }
                        Err(error) => {
                            qr.insert("poll".into(), json!({"ok": false, "error": error}));
                        }
                    }
                }
                report.insert("qr".into(), Value::Object(qr));
            }
            Err(error) => {
                failed = true;
                report.insert("qr".into(), json!({"ok": false, "error": error}));
            }
        }
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&Value::Object(report)).unwrap_or_default()
        );
    } else {
        print_text(&report);
    }

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn print_text(report: &Map<String, Value>) {
    for (name, value) in report {
        println!("{name}: {value}");
    }
}

fn cookie(cookies: &[String], name: &str) -> Option<String> {
    cookies.iter().find_map(|cookie| {
        cookie
            .split(';')
            .next()
            .and_then(|pair| pair.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    })
}

async fn timed<F, T, E>(future: F) -> Result<T, String>
where
    F: Future<Output = Result<T, E>>,
    E: Display,
{
    match timeout(REQUEST_TIMEOUT, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!(
            "request timed out after {}s",
            REQUEST_TIMEOUT.as_secs()
        )),
    }
}

struct Args {
    query: String,
    json: bool,
    skip_qr: bool,
}

impl Args {
    fn parse() -> Self {
        let mut args = Self {
            query: "晴天 周杰伦".into(),
            json: false,
            skip_qr: false,
        };
        let mut iter = env::args().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--json" => args.json = true,
                "--skip-qr" => args.skip_qr = true,
                "--query" => {
                    if let Some(query) = iter.next() {
                        args.query = query;
                    }
                }
                "--help" | "-h" => {
                    println!("usage: ncm-api-probe [--query TEXT] [--json] [--skip-qr]");
                    std::process::exit(0);
                }
                other => {
                    eprintln!("unknown argument: {other}");
                    eprintln!("usage: ncm-api-probe [--query TEXT] [--json] [--skip-qr]");
                    std::process::exit(2);
                }
            }
        }
        args
    }
}
