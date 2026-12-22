//! Agent program definitions (`agents/*.toml`). Adding a program means adding a data file.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDef {
    pub name: String,
    pub title: String,
    /// Program name (searched on PATH) or full path.
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Argument that takes the model name, e.g. `--model`.
    #[serde(default)]
    pub model_arg: Option<String>,
    /// Argument that takes the effort level, e.g. `--effort`.
    #[serde(default)]
    pub effort_arg: Option<String>,
    /// Argument that starts a new session with a given id, e.g. `--session-id`.
    #[serde(default)]
    pub session_id_arg: Option<String>,
    /// Argument that resumes a session by id, e.g. `--resume`.
    #[serde(default)]
    pub resume_arg: Option<String>,
    /// Argument that loads an extra MCP config file, e.g. `--mcp-config`. Orkestra passes a
    /// file that connects its own agent door, so the agent can find and use every feature.
    #[serde(default)]
    pub mcp_config_arg: Option<String>,
    /// Argument that loads an extra settings file for this session only, used to bind the
    /// sub agent hooks (INT-004), e.g. claude's `--settings`. Orkestra passes its own file in
    /// its data folder; the user's settings file is not written. Without it the tree shows
    /// "sub agents not reported" for this program.
    #[serde(default)]
    pub child_hooks_arg: Option<String>,
    /// Name of the program's own hook event for its notifications (claude: `Notification`,
    /// code.claude.com/docs/en/hooks). When set, the hook file Orkestra writes for
    /// `child_hooks_arg` makes that event run `orkestra notify-report`, which becomes a
    /// `terminal.notify` event of kind `hook` (adım 5c, MIMARI §14a). Data, not code.
    #[serde(default)]
    pub notify_hook_event: Option<String>,
    /// Environment variable that names the program's settings folder (e.g.
    /// `CLAUDE_CONFIG_DIR`). An account (account.add) is such a folder; without this field the
    /// program has no accounts.
    #[serde(default)]
    pub config_dir_env: Option<String>,
    /// Arguments that make the program print its quota usage and exit (its own official
    /// command). Without them usage.read says the quota cannot be read.
    #[serde(default)]
    pub usage_args: Option<Vec<String>>,
    /// Why the quota cannot be read without an official command (shown by usage.read).
    #[serde(default)]
    pub usage_note: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Screen texts that show the agent's state (data only for now).
    #[serde(default)]
    pub status_markers: BTreeMap<String, Vec<String>>,
    /// How the program runs as a helper (helper.start): one task, then it exits.
    /// Without this section the program cannot be a helper.
    #[serde(default)]
    pub helper: Option<HelperDef>,
    /// How the program runs as a member of a debate, a reviewer or an advisor (adım 5a,
    /// MIMARI §13): an interactive session opened with a first prompt; the core then writes
    /// to its terminal input. Without this section the program cannot be a member.
    #[serde(default)]
    pub member: Option<MemberDef>,
    /// Turn end signal of this program (adım 5a, MIMARI §13.4): `hook` (the program's own
    /// hook event calls `orkestra turn-report`; claude: Stop), `status` (the agent calls
    /// agent.status.set at the end of a turn) or `quiet` (the terminal is quiet for
    /// advisor.quiet_seconds after output). Missing = `quiet`.
    #[serde(default)]
    pub turn_signal: Option<String>,
    /// Where an advisor reads the new part of a turn: `transcript` (the conversation file the
    /// turn report names) or `screen` (the difference of the terminal text). Missing = `screen`.
    #[serde(default)]
    pub turn_source: Option<String>,
    /// Where the user installs the program (INT-006, AC-030): shown when no program is
    /// installed and in agent.programs. Data, not code.
    #[serde(default)]
    pub install_url: Option<String>,
    /// Official install command line (first run card, MIMARI §16.3).
    #[serde(default)]
    pub install_command: Option<String>,
    /// Arguments that make the program print its version and exit (agent.programs).
    #[serde(default)]
    pub version_args: Option<Vec<String>>,
    /// Resume as a subcommand instead of a flag (INT-006, MIMARI §14.4: `codex resume <id>`):
    /// these words go first on the command line, `{session}` is the session id. Wins over
    /// `resume_arg`.
    #[serde(default)]
    pub resume_command: Option<Vec<String>>,
    /// Feature whose switch shows this program (adım 5b: `local_models` for Orkestra's own
    /// agent). While the feature is off the definition is not listed, not chosen and not
    /// launched (AC-029).
    #[serde(default)]
    pub feature: Option<String>,
    /// Milliseconds between a text written to the program's input and the Enter that sends it
    /// (gerçek-1, MIMARI §14a). A program that counts a long single write as a paste turns the
    /// Enter in that write into a line break; the Enter therefore goes in a second write after
    /// this wait. Missing = 400.
    #[serde(default)]
    pub send_delay_ms: Option<u64>,
    /// Signs at the start of the program's window title that say what it does (gerçek-1,
    /// MIMARI §14a). Data: a sign missing from the lists is shown as part of the title.
    #[serde(default)]
    pub title_marks: Option<TitleMarks>,
    /// First characters of a typed line that is a command of the program itself and starts no
    /// agent turn (claude: `/` and `!`). The turn source of the card status does not count such
    /// a line as new input, because the program reports no turn end for it (gerçek-1, karar 6).
    #[serde(default)]
    pub command_prefixes: Vec<String>,
    /// Control level data of the program (INT-007, MIMARI §5a): the permission flags per level,
    /// the flag names that make the user's own flag win, the tool hook matcher and the tool
    /// names by kind. Without this section Orkestra adds no permission flag; the level then
    /// holds only for Orkestra's tool check and commands (`agent.programs`: "permission flag
    /// undefined").
    #[serde(default)]
    pub launch: Option<LaunchDef>,
    /// Name of the program's OWN tool for asking the user a question (INT-008, agent_tools). Missing =
    /// the program has none. When set, the help text of `ask.user` tells the agent to use its own tool
    /// first; Orkestra's `ask.*` tools are extra and never replace it.
    #[serde(default)]
    pub own_ask_tool: Option<String>,
    /// Name of the program's OWN task list tool (INT-008, agent_tools); same rule as `own_ask_tool`.
    #[serde(default)]
    pub own_task_tool: Option<String>,
}

/// `[launch]` of an agent definition (INT-007).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchDef {
    /// Program arguments per control level (`sorar`, `kritik`, `tam`); `program` adds none. An
    /// empty table (or a missing level) adds nothing for that level.
    #[serde(default)]
    pub permission_args: BTreeMap<String, Vec<String>>,
    /// Names of the program's own permission flags. A flag of this list in the user's
    /// `extra_args` wins: Orkestra then adds no permission flag of its own.
    #[serde(default)]
    pub permission_flag_names: Vec<String>,
    /// Matcher of the program's tool hook for Orkestra's tool check: which tools call
    /// `agent.tool.check`. Missing = the previous list is not used; the hook file has no tool
    /// hook for this program.
    #[serde(default)]
    pub tool_matcher: Option<String>,
    /// Tool names that run a shell command (the command is `tool_input.command`).
    #[serde(default)]
    pub shell_tools: Vec<String>,
    /// Tool names that write a file (the path is in `tool_input`).
    #[serde(default)]
    pub file_write_tools: Vec<String>,
    /// Why the table is empty (shown by `agent.programs` as "permission flag undefined").
    #[serde(default)]
    pub note: Option<String>,
}

/// Default wait between the text and its Enter (`send_delay_ms`).
pub const DEFAULT_SEND_DELAY_MS: u64 = 400;

/// Signs at the start of the window title (`[title_marks]` in the definition).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleMarks {
    /// Signs the program shows while it works (a spinner turns through them).
    #[serde(default)]
    pub working: Vec<String>,
    /// Signs the program shows while it waits for the user.
    #[serde(default)]
    pub idle: Vec<String>,
}

impl AgentDef {
    /// True when Orkestra can resume a session of this program by the id it gave at launch:
    /// the program takes a session id at launch and has a resume flag or command.
    pub fn resumable(&self) -> bool {
        self.session_id_arg.is_some() && (self.resume_arg.is_some() || self.resume_command.is_some())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberDef {
    /// First prompt of the interactive session; `{brief}` is the member's task file path.
    /// The task text itself never goes on the command line.
    pub prompt: String,
    /// Extra arguments for every member session.
    #[serde(default)]
    pub args: Vec<String>,
    /// Arguments that open the session read only (reviewers, advisors, debate members).
    #[serde(default)]
    pub readonly_args: Vec<String>,
    /// Argument that gives the program extra folders (e.g. `--add-dir`): the member's own
    /// task folder is passed with it.
    #[serde(default)]
    pub add_dir_arg: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperDef {
    /// Arguments that make the program run one task without asking and exit (e.g. `-p`).
    #[serde(default)]
    pub args: Vec<String>,
    /// Last argument: the short task prompt; `{brief}` is the task file path and `{result}`
    /// the result file path. The task text itself never goes on the command line.
    pub prompt: String,
    /// Argument that gives the program extra folders it may read and write (e.g. `--add-dir`).
    /// The task file's folder and the result file's folder are passed with it (Han kararı 5b).
    #[serde(default)]
    pub add_dir_arg: Option<String>,
    /// Program arguments per control level (`permissions.mode`: program, sorar, kritik, tam;
    /// INT-007). The `program` line is required: a helper runs without a screen and cannot ask
    /// the program's own questions, so the line says how it runs when Orkestra leaves the
    /// permission setup alone (Han kararı 5a). `{permission_tool}` stands for
    /// Orkestra's approval tool on the agent door (`PERMISSION_TOOL`): the program's permission
    /// questions then go to Orkestra's approval list. Without this table the helper gets no
    /// permission arguments; with it, a mode missing from the table refuses the start.
    #[serde(default)]
    pub permission_args: Option<BTreeMap<String, Vec<String>>>,
}

/// Placeholder in `[helper.permission_args]` for Orkestra's approval tool.
pub const PERMISSION_TOOL_PLACEHOLDER: &str = "{permission_tool}";
/// Full MCP name of Orkestra's approval tool: server `orkestra` (the key in the agent door
/// config, lib.rs `write_mcp_config`) and tool `orkestra_permission` (orkestra-cli mcp.rs).
pub const PERMISSION_TOOL: &str = "mcp__orkestra__orkestra_permission";

/// Folder with agent definitions: `ORKESTRA_AGENTS_DIR`, else `agents/` next to the program,
/// else the repository's `agents/` folder.
pub fn agents_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ORKESTRA_AGENTS_DIR") {
        return PathBuf::from(d);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("agents");
            // Kurulu Orkestra depodaki klasöre hiç düşmez: eksik dosya görünür kalır.
            if p.is_dir() || crate::kurulum::is_installed_folder(dir) {
                return p;
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents")
}

pub fn load_all(dir: &Path) -> Vec<(AgentDef, Option<String>)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        // INT-006: `<program>.features.toml` is the program's feature list, not a definition.
        .filter(|p| !p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".features.toml")))
        .collect();
    files.sort();
    for f in files {
        match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|s| toml::from_str::<AgentDef>(&s).map_err(|e| e.to_string())) {
            Ok(def) => out.push((def, None)),
            Err(e) => {
                let name = f.file_stem().and_then(|s| s.to_str()).unwrap_or("?").to_string();
                out.push((
                    AgentDef {
                        name: name.clone(),
                        title: name,
                        program: String::new(),
                        args: vec![],
                        model_arg: None,
                        effort_arg: None,
                        session_id_arg: None,
                        resume_arg: None,
                        mcp_config_arg: None,
                        child_hooks_arg: None,
                        notify_hook_event: None,
                        config_dir_env: None,
                        usage_args: None,
                        install_command: None,
                        usage_note: None,
                        env: BTreeMap::new(),
                        status_markers: BTreeMap::new(),
                        helper: None,
                        member: None,
                        turn_signal: None,
                        turn_source: None,
                        install_url: None,
                        version_args: None,
                        resume_command: None,
                        feature: None,
                        send_delay_ms: None,
                        title_marks: None,
                        command_prefixes: vec![],
                        launch: None,
                        own_ask_tool: None,
                        own_task_tool: None,
                    },
                    Some(e),
                ))
            }
        }
    }
    out
}

pub fn find(dir: &Path, name: &str) -> Result<AgentDef, String> {
    for (def, err) in load_all(dir) {
        if def.name == name {
            return match err {
                None => Ok(def),
                Some(e) => Err(format!("agent definition {name} is invalid: {e}")),
            };
        }
    }
    Err(format!("no agent definition named {name} in {}", dir.display()))
}

pub struct LaunchArgs<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub session_id: &'a str,
    pub resume: bool,
    pub mcp_config: Option<&'a Path>,
    /// Orkestra's hook settings file for sub agent reports (INT-004), if any.
    pub child_hooks: Option<&'a Path>,
    /// Permission arguments of the control level (INT-007, `[launch.permission_args]`); empty for
    /// level `program`, a plain launch and a helper (which has its own).
    pub permission: Vec<String>,
    /// Helper run (see `HelperArgs`).
    pub helper: Option<HelperArgs>,
    /// Member run (see `MemberArgs`): debate member, reviewer or advisor.
    pub member: Option<MemberArgs>,
}

/// What a member session (debate, review, advisor) adds to the command line.
pub struct MemberArgs {
    /// The filled first prompt.
    pub prompt: String,
    /// Read-only arguments when the session must not write (empty otherwise).
    pub readonly: Vec<String>,
    /// The definition's member arguments.
    pub extra: Vec<String>,
    /// (flag, folders) for the extra folders, if the definition has `add_dir_arg`.
    pub add_dirs: Option<(String, Vec<String>)>,
}

/// What a helper run adds to the command line.
pub struct HelperArgs {
    /// Permission arguments for the current permission mode (placeholder already filled).
    pub permission: Vec<String>,
    /// The definition's helper arguments (e.g. `-p`).
    pub extra: Vec<String>,
    /// The filled prompt.
    pub prompt: String,
    /// (flag, folders) for the extra folders, if the definition has `add_dir_arg`.
    pub add_dirs: Option<(String, Vec<String>)>,
}

pub fn build_args(def: &AgentDef, a: &LaunchArgs) -> Vec<String> {
    let mut args = def.args.clone();
    if let (Some(flag), Some(m)) = (&def.model_arg, a.model.filter(|s| !s.is_empty())) {
        args.push(flag.clone());
        args.push(m.to_string());
    }
    if let (Some(flag), Some(e)) = (&def.effort_arg, a.effort.filter(|s| !s.is_empty())) {
        args.push(flag.clone());
        args.push(e.to_string());
    }
    if a.resume && def.resume_command.is_some() {
        // A resume subcommand goes first (`codex resume <id> ...`).
        let words = def.resume_command.clone().unwrap_or_default();
        let mut head: Vec<String> = words.iter().map(|w| w.replace("{session}", a.session_id)).collect();
        head.extend(args);
        args = head;
    } else if a.resume {
        if let Some(flag) = &def.resume_arg {
            args.push(flag.clone());
            args.push(a.session_id.to_string());
        }
    } else if let Some(flag) = &def.session_id_arg {
        args.push(flag.clone());
        args.push(a.session_id.to_string());
    }
    args.extend(a.permission.iter().cloned());
    // Order: permission arguments, helper arguments, prompt, extra folders, MCP config. The
    // prompt goes before `--add-dir <directories...>` and `--mcp-config <configs...>`: both
    // take several values and would swallow a prompt written after them.
    if let Some(h) = &a.helper {
        args.extend(h.permission.iter().cloned());
        args.extend(h.extra.iter().cloned());
        args.push(h.prompt.clone());
        if let Some((flag, dirs)) = &h.add_dirs {
            if !dirs.is_empty() {
                args.push(flag.clone());
                args.extend(dirs.iter().cloned());
            }
        }
    }
    // Member order: the first prompt right after the single-value options, then the read-only
    // and member arguments, then the extra folders. Options that take several values
    // (`--allowedTools`, `--add-dir`) stop at the next option, so the prompt stays whole.
    if let Some(m) = &a.member {
        args.push(m.prompt.clone());
        args.extend(m.readonly.iter().cloned());
        args.extend(m.extra.iter().cloned());
        if let Some((flag, dirs)) = &m.add_dirs {
            if !dirs.is_empty() {
                args.push(flag.clone());
                args.extend(dirs.iter().cloned());
            }
        }
    }
    if let (Some(flag), Some(p)) = (&def.mcp_config_arg, a.mcp_config) {
        args.push(flag.clone());
        args.push(p.display().to_string());
    }
    if let (Some(flag), Some(p)) = (&def.child_hooks_arg, a.child_hooks) {
        args.push(flag.clone());
        args.push(p.display().to_string());
    }
    args
}

/// The member prompt with `{brief}` filled in.
pub fn member_prompt(m: &MemberDef, brief: &str) -> String {
    m.prompt.replace("{brief}", brief)
}

/// The helper prompt with `{brief}` and `{result}` filled in.
pub fn helper_prompt(h: &HelperDef, brief: &str, result: &str) -> String {
    h.prompt.replace("{brief}", brief).replace("{result}", result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The prompt stays right after the helper arguments, before the multi-value options.
    #[test]
    fn helper_argument_order() {
        let def: AgentDef = toml::from_str(
            "name = \"x\"\ntitle = \"X\"\nprogram = \"x\"\nmcp_config_arg = \"--mcp-config\"\n[helper]\nargs = [\"-p\"]\nprompt = \"{brief} {result}\"\nadd_dir_arg = \"--add-dir\"\n[helper.permission_args]\nsorar = [\"--permission-mode\", \"default\", \"--permission-prompt-tool\", \"{permission_tool}\"]\n",
        )
        .unwrap();
        let h = def.helper.clone().unwrap();
        assert_eq!(h.permission_args.as_ref().unwrap()["sorar"][3], PERMISSION_TOOL_PLACEHOLDER);
        let args = build_args(
            &def,
            &LaunchArgs {
                model: None,
                effort: None,
                session_id: "s",
                resume: false,
                child_hooks: None,
                permission: vec![],
                mcp_config: Some(Path::new("c.json")),
                helper: Some(HelperArgs {
                    permission: vec!["--permission-mode".into(), "default".into()],
                    extra: h.args.clone(),
                    prompt: helper_prompt(&h, "b.md", "r.md"),
                    add_dirs: Some(("--add-dir".into(), vec!["d1".into(), "d2".into()])),
                }),
                member: None,
            },
        );
        assert_eq!(args, ["--permission-mode", "default", "-p", "b.md r.md", "--add-dir", "d1", "d2", "--mcp-config", "c.json"]);
    }

    /// The shipped claude definition maps every Orkestra permission mode (Han kararı 5a) and
    /// gives the extra folders (5b); a missing mode would refuse helper.start in that mode.
    #[test]
    fn shipped_claude_definition_maps_every_mode() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents");
        let def = find(&dir, "claude").unwrap();
        let h = def.helper.unwrap();
        assert_eq!(h.add_dir_arg.as_deref(), Some("--add-dir"));
        let table = h.permission_args.unwrap();
        let modes: Vec<&String> = table.keys().collect();
        assert_eq!(modes, ["kritik", "program", "sorar", "tam"]);
        for (mode, args) in &table {
            assert_eq!(args[0], "--permission-mode", "{mode}");
        }
        assert!(table["sorar"].iter().any(|a| a == PERMISSION_TOOL_PLACEHOLDER), "sorar asks Orkestra");
        assert!(table["program"].iter().any(|a| a == PERMISSION_TOOL_PLACEHOLDER), "program: the helper asks Orkestra, it cannot ask on a screen");
    }

    /// Adım 5a: a member session keeps its first prompt whole: the prompt comes right after
    /// the single-value options, before the options that take several values. The shipped
    /// claude definition has a member section with read-only arguments and a turn signal.
    #[test]
    fn member_argument_order_and_shipped_claude_member() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents");
        let def = find(&dir, "claude").unwrap();
        let m = def.member.clone().expect("claude has a [member] section");
        assert_eq!(def.turn_signal.as_deref(), Some("hook"));
        assert_eq!(def.turn_source.as_deref(), Some("transcript"));
        assert!(m.readonly_args.iter().any(|a| a == "Write"), "{:?}", m.readonly_args);
        let args = build_args(
            &def,
            &LaunchArgs {
                model: Some("opus"),
                effort: None,
                session_id: "s1",
                resume: false,
                mcp_config: Some(Path::new("c.json")),
                child_hooks: Some(Path::new("h.json")),
                permission: vec![],
                helper: None,
                member: Some(MemberArgs {
                    prompt: member_prompt(&m, "D:/t/uye/brief.md"),
                    readonly: m.readonly_args.clone(),
                    extra: m.args.clone(),
                    add_dirs: Some(("--add-dir".into(), vec!["D:/t/uye".into()])),
                }),
            },
        );
        let pi = args.iter().position(|a| a.contains("D:/t/uye/brief.md")).expect("prompt present");
        assert_eq!(&args[..pi], ["--model", "opus", "--session-id", "s1"], "prompt right after the single-value options: {args:?}");
        let ro = args.iter().position(|a| a == "--disallowedTools").unwrap();
        let add = args.iter().position(|a| a == "--add-dir").unwrap();
        let mcp = args.iter().position(|a| a == "--mcp-config").unwrap();
        assert!(pi < ro && ro < add && add < mcp, "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("h.json"));
    }
}
