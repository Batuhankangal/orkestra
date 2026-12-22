//! Command line: arguments, start-up (model, shell, session), prompt or interactive mode.

use crate::agent::{Agent, RunEnd};
use crate::config::{EditFormat, Limits, Model};
use crate::core::{Core, SMALL_TIMEOUT_S, START_TIMEOUT_S};
use crate::session::Session;
use crate::tools::ToolCtx;
use crate::util::show;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::PathBuf;

pub const HELP: &str = "orkestra-agent — Orkestra'nın kendi kod ajanı (yerel model, OpenAI uyumlu sohbet ucu)

Kullanım:
  orkestra-agent [seçenekler]
  orkestra-agent bench --dir <klasör> [--seed <n>] [--count <n>] [model seçenekleri]

Seçenekler:
  --cwd <klasör>          çalışma klasörü (varsayılan: bulunulan klasör)
  --session-id <id>       yeni oturuma bu kimliği ver
  --resume <id>           kayıtlı oturumu sürdür
  --continue              bu klasörün en yeni oturumunu sürdür
  --fork <id> [--at <kayıt id>]  oturumu o kayda kadar yeni dosyaya çatalla
  --prompt <metin>        tek görevi yürüt ve çık
  --base-url <url> --model <ad> --context <n>
                          model ucunu doğrudan ver (local.start çağrılmaz)
  --edit-format <replace|hashline>  (yalnız --base-url ile)
  --vision                modelin görüntü girdisi var (yalnız --base-url ile; image_read açılır)
  --help, --version

Etkileşimli kipte satır yaz; ajan çalışırken yazılan satır bir sonraki tur sınırında modele gider.
/çık ya da /exit ile çıkılır.";

#[derive(Default, Debug)]
pub struct Args {
    pub cwd: Option<String>,
    pub session_id: Option<String>,
    pub resume: Option<String>,
    pub cont: bool,
    pub fork: Option<String>,
    pub at: Option<String>,
    pub prompt: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub context: Option<u64>,
    pub edit_format: Option<String>,
    pub vision: bool,
}

pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.iter();
    while let Some(k) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or(format!("{name} bir değer ister"));
        match k.as_str() {
            "--cwd" => a.cwd = Some(val(k)?),
            "--session-id" => a.session_id = Some(val(k)?),
            "--resume" => a.resume = Some(val(k)?),
            "--continue" => a.cont = true,
            "--fork" => a.fork = Some(val(k)?),
            "--at" => a.at = Some(val(k)?),
            "--prompt" => a.prompt = Some(val(k)?),
            "--base-url" => a.base_url = Some(val(k)?),
            "--model" => a.model = Some(val(k)?),
            "--context" => a.context = Some(val(k)?.parse().map_err(|_| "--context bir sayı ister".to_string())?),
            "--edit-format" => a.edit_format = Some(val(k)?),
            "--vision" => a.vision = true,
            other => return Err(format!("bilinmeyen seçenek: {other} (--help)")),
        }
    }
    if a.at.is_some() && a.fork.is_none() {
        return Err("--at yalnız --fork ile kullanılır".into());
    }
    if [a.resume.is_some(), a.cont, a.fork.is_some()].iter().filter(|b| **b).count() > 1 {
        return Err("--resume, --continue ve --fork birlikte verilemez".into());
    }
    Ok(a)
}

fn default_shell() -> String {
    if cfg!(windows) { "powershell".into() } else { "git-bash".into() }
}

pub fn main(argv: Vec<String>) -> i32 {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return 0;
    }
    if argv.iter().any(|a| a == "--version" || a == "-V") {
        println!("orkestra-agent {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if argv.first().map(String::as_str) == Some("bench") {
        return crate::bench::main(&argv[1..]);
    }
    let args = match parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("orkestra-agent: {e}");
            return 2;
        }
    };
    let cwd = match &args.cwd {
        Some(c) => {
            let p = PathBuf::from(c);
            if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) }
        }
        None => std::env::current_dir().unwrap_or_default(),
    };
    if !cwd.is_dir() {
        eprintln!("orkestra-agent: çalışma klasörü yok: {}", show(&cwd));
        return 2;
    }
    let core = Core::load();

    // Model: from the command line, or from the core (local.start).
    let (model, from_core) = match &args.base_url {
        Some(url) => (
            Model {
                base_url: url.trim_end_matches('/').to_string(),
                model: args.model.clone().unwrap_or_default(),
                context: args.context.unwrap_or(8192),
                chat_only: false,
                chat_only_reason: String::new(),
                edit_format: if args.edit_format.as_deref() == Some("hashline") { EditFormat::Hashline } else { EditFormat::Replace },
                vision: args.vision,
                limits: Limits::default(),
                source: "komut satırı".into(),
            },
            false,
        ),
        None => {
            eprintln!("[model] yerel model hazırlanıyor (local.start)…");
            let started = core.invoke("local.start", json!({}), START_TIMEOUT_S).and_then(|r| Model::from_start(&r));
            match started {
                Ok(m) => (m, true),
                Err(e) => {
                    eprintln!("orkestra-agent: yerel model başlatılamadı; model çağrılmadı. Neden: {e}");
                    return 2;
                }
            }
        }
    };
    if model.chat_only {
        let why = if model.chat_only_reason.is_empty() { "neden bildirilmedi".to_string() } else { model.chat_only_reason.clone() };
        eprintln!("[model] bu model yalnız sohbet kipinde: araçlar kapalı ({why})");
    }
    let shell = match core.invoke("settings.get", json!({ "key": "terminal.default_shell" }), SMALL_TIMEOUT_S) {
        Ok(v) => v["value"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(default_shell),
        Err(_) => default_shell(),
    };

    // Session.
    let session = if let Some(id) = &args.resume {
        match Session::find(id) {
            Some(p) => Session::open(&p),
            None => Err(format!("{id} oturumu bulunamadı")),
        }
    } else if args.cont {
        match Session::latest(&cwd) {
            Some(p) => Session::open(&p),
            None => Session::create(&cwd, args.session_id.as_deref(), None),
        }
    } else if let Some(id) = &args.fork {
        match Session::find(id) {
            Some(p) => Session::fork(&p, args.at.as_deref(), &cwd),
            None => Err(format!("{id} oturumu bulunamadı")),
        }
    } else {
        Session::create(&cwd, args.session_id.as_deref(), None)
    };
    let session = match session {
        Ok(s) => s,
        Err(e) => {
            eprintln!("orkestra-agent: {e}");
            return 2;
        }
    };
    eprintln!("[oturum] {} ({})", session.id, show(&session.path));
    eprintln!("[model] {} @ {} (bağlam {} token, kaynak {})", if model.model.is_empty() { "(ad yok)" } else { &model.model }, model.base_url, model.context, model.source);
    if core.port.is_none() {
        eprintln!("[onay] {}; araçlar onay kapısına ulaşamayacağı için çalışmaz", core.missing.clone().unwrap_or_default());
    }

    crate::agent::osc_title(None, &model.model);
    let home = crate::util::home();
    let system = crate::prompt::build(&model, &cwd, &home, &shell);
    let tools = ToolCtx::new(cwd.clone(), core.clone(), model.clone(), session.dir(), shell);
    let mut agent = Agent::new(core, model, from_core, session, system, tools);
    // External tool servers start with the session and stop with it (karar 12).
    agent.tools.mcp.sync();

    let code = if let Some(p) = &args.prompt {
        let end = agent.run(p);
        let code = report(&end);
        agent.status("done", "bitti");
        code
    } else {
        interactive(&mut agent)
    };
    agent.tools.jobs.kill_all();
    agent.tools.mcp.shutdown();
    code
}

fn report(end: &RunEnd) -> i32 {
    match end {
        RunEnd::Done => 0,
        RunEnd::Limit(why) => {
            eprintln!("[durdu] {why}");
            3
        }
        RunEnd::Failed(e) => {
            eprintln!("[hata] {e}");
            1
        }
    }
}

fn interactive(agent: &mut Agent) -> i32 {
    // One reader thread: blocking line reads, sent over a channel. While the agent runs, lines
    // become steering or follow-up messages; while idle the main thread blocks on the channel.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    interactive_loop(agent, rx)
}

fn interactive_loop(agent: &mut Agent, rx: std::sync::mpsc::Receiver<String>) -> i32 {
    let mut rx = rx;
    loop {
        agent.status("idle", "bekliyor");
        print!("> ");
        let _ = std::io::stdout().flush();
        let line = match rx.recv() {
            Ok(l) => l,
            Err(_) => break,
        };
        let t = line.trim().to_string();
        if t.is_empty() {
            continue;
        }
        if matches!(t.as_str(), "/exit" | "/quit" | "/çık" | "/cik") {
            break;
        }
        agent.input = Some(rx);
        let end = agent.run(&t);
        let _ = report(&end);
        rx = match agent.input.take() {
            Some(r) => r,
            None => break,
        };
    }
    agent.status("done", "bitti");
    0
}
