//! One plain verdict for each thing a plugin declares or each registrar it calls.
//!
//! Words: works, works with limits, not proven, refused (with a reason), needs Mercury (with
//! the request). "works" is used only for tool shapes that the test kit proved: the SDK TestHost
//! and Mercury gave the same result, and a deliberate break failed (see `PROVEN`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Works,
    WorksWithLimits,
    NotProven,
    Refused,
    NeedsMercury,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Self::Works => "works",
            Self::WorksWithLimits => "works with limits",
            Self::NotProven => "not proven",
            Self::Refused => "refused",
            Self::NeedsMercury => "needs Mercury",
        }
    }
}

/// One item that the inspection found.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub kind: String,
    pub name: String,
    pub availability: String,
    pub context: bool,
    pub is_async: bool,
    pub requires_env: Vec<String>,
    /// Host services that the tool's source reads on its call context (`services`, `session`).
    pub services: Vec<String>,
    /// check could not read the source of a tool that takes the call context.
    pub code_unread: bool,
}

#[derive(Debug)]
pub struct Judged {
    pub kind: String,
    pub name: String,
    pub verdict: Verdict,
    pub reason: String,
    pub requires_env: Vec<String>,
}

impl Judged {
    /// A tool that sdk-bridge can serve.
    pub fn serves(&self) -> bool {
        self.kind == "tool" && matches!(self.verdict, Verdict::Works | Verdict::WorksWithLimits | Verdict::NotProven)
    }

    pub fn label(&self) -> String {
        format!("{} '{}' ({})", kind_words(&self.kind), self.name, self.verdict.word())
    }
}

/// What Mercury's Python host said about a register(ctx) plugin (`hermes/describe`).
#[derive(Debug, Default)]
pub struct Described {
    pub load_error: Option<String>,
    pub unsupported: Vec<String>,
    pub kinds: Vec<String>,
}

/// Mercury's published plugin contract: class name to status, read from the host at run time.
pub type Contract = BTreeMap<String, String>;

/// Tool shapes that the test kit proved (kit/README.md). A shape that is false here is "not proven".
/// The merged SDK refuses async tools at import, so no async tool reaches this point.
pub struct Proof {
    pub plain: bool,
    pub is_async: bool,
    pub context: bool,
    pub zero_check: bool,
    pub requires_env: bool,
}

pub const PROVEN: Proof = Proof { plain: true, is_async: false, context: true, zero_check: true, requires_env: true };

pub fn kind_words(kind: &str) -> String {
    let words = match kind {
        "tool" => "tool",
        "hook" => "event hook",
        "middleware" => "middleware",
        "setup" => "setup function",
        "extension:SlashCommand" => "slash command",
        "extension:CliCommand" => "CLI command",
        "extension:Rpc" => "RPC method",
        "extension:IdleTask" => "idle task",
        "extension:AuxiliaryTask" => "auxiliary task",
        "extension:Skill" => "skill",
        "extension:LocaleDir" => "locale folder",
        "surface:SystemPromptSection" => "system prompt section",
        "surface:ApprovalTransport" => "approval transport",
        "surface:RedactionPatterns" => "redaction patterns",
        "surface:SessionEnv" => "session environment",
        "provider_factory" => "provider factory",
        "model_provider" => "model provider",
        "speech" => "speech provider",
        "memory" => "memory provider",
        "blueprint" => "cron blueprint",
        "platform" => "messaging platform",
        "endpoint:Button" => "button",
        "endpoint:HttpRoute" => "HTTP route",
        "unknown" => "unknown declaration",
        "registrar" => "registrar",
        other if other.starts_with("provider:") => "provider",
        other => return other.replace(':', " "),
    };
    words.to_owned()
}

/// The Mercury contract class for an SDK declaration kind, if Mercury has one.
fn contract_class(kind: &str) -> Option<&'static str> {
    let fixed = match kind {
        "hook" => "hook",
        "extension:SlashCommand" => "command",
        "surface:SystemPromptSection" => "system_prompt_section",
        "memory" => "memory_provider",
        "extension:Skill" => "skill",
        "platform" => "messaging_platform",
        "model_provider" => "model_provider",
        "blueprint" => "cron",
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed);
    }
    let ancestry = kind.strip_prefix("provider:")?;
    let names: Vec<&str> = ancestry.split(',').collect();
    let pairs = [
        ("TerminalEnvironmentProvider", "terminal_provider"),
        ("BrowserProvider", "browser_provider"),
        ("BrowserPageBackend", "browser_provider"),
        ("SecretSource", "secret_store"),
        ("DelegationProvider", "delegation"),
        ("ContextReferenceProvider", "context_reference"),
        ("MemoryProvider", "memory_provider"),
        ("ModelProvider", "model_provider"),
    ];
    pairs.iter().find(|(base, _)| names.contains(base)).map(|(_, class)| *class)
}

/// What check looks for in the source of a tool that takes the call context, and what it misses.
const CONTEXT_READ: &str = "check looked in its source for services or session read on its call context (also with getattr and a fixed name, and in plugin functions that it calls by plain name with the context) and found none. It does not see a copy of the context under another name, a built name, module.function or method helpers, decorated helpers, or decorator code; such a use returns an error.";
const CONTEXT_UNREAD: &str = "check could not read its source, so it cannot tell whether the tool uses services or session; such a use returns an error.";

fn judge_tool(item: &Item, proof: &Proof) -> (Verdict, String) {
    if item.availability == "services" {
        return (
            Verdict::Refused,
            "Its 'available' check asks for Hermes services. sdk-bridge has none to give, so it cannot tell when the tool is ready.".to_owned(),
        );
    }
    if !item.services.is_empty() {
        let (uses, errors): (Vec<&str>, Vec<&str>) = item
            .services
            .iter()
            .map(|name| match name.as_str() {
                "session" => ("call.session (the chat session)", "\"No session bound to this invocation\""),
                _ => ("call.services (data_dir and the other Hermes services)", "\"No profile services bound to this invocation\""),
            })
            .unzip();
        return (
            Verdict::Refused,
            format!(
                "Its source reads {} on its call context. sdk-bridge gives no Hermes services and no session, so each call that reaches that code fails with {}. check found this in the tool's source, or in a plugin function that the tool passes its call context to, without running it.",
                uses.join(" and "),
                errors.join(" or ")
            ),
        );
    }
    let mut limits = Vec::new();
    if item.context {
        limits.push(format!(
            "It gets an empty chat ID, no Hermes services (no data_dir) and no session. {}",
            if item.code_unread { CONTEXT_UNREAD } else { CONTEXT_READ }
        ));
    }
    if !item.requires_env.is_empty() {
        limits.push(format!(
            "serve passes {} to the plugin only when you name it: serve --pass-env NAME.",
            item.requires_env.join(", ")
        ));
    }
    let shapes = [
        (true, proof.plain, "a plain tool"),
        (item.is_async, proof.is_async, "an async tool"),
        (item.context, proof.context, "a tool that takes the call context"),
        (item.availability == "zero", proof.zero_check, "a tool with an 'available' check"),
        (!item.requires_env.is_empty(), proof.requires_env, "a tool that names environment variables"),
    ];
    let unproven: Vec<&str> = shapes.iter().filter(|(has, proven, _)| *has && !*proven).map(|(_, _, what)| *what).collect();
    if !unproven.is_empty() {
        limits.insert(0, format!("No test-kit case proves {} yet.", unproven.join(" or ")));
        return (Verdict::NotProven, limits.join(" "));
    }
    if limits.is_empty() {
        (Verdict::Works, String::new())
    } else {
        (Verdict::WorksWithLimits, limits.join(" "))
    }
}

fn judge_declaration(item: &Item, contract: &Contract) -> (Verdict, String) {
    let words = kind_words(&item.kind);
    match item.kind.as_str() {
        "unknown" => {
            return (
                Verdict::Refused,
                format!("sdk-bridge does not know this SDK declaration ('{}'). It is refused until someone checks it.", item.name),
            );
        }
        "setup" => {
            return (
                Verdict::Refused,
                "A setup function runs at plugin start with Hermes services. sdk-bridge has no services to give it. Tools that need setup may fail.".to_owned(),
            );
        }
        _ => {}
    }
    let Some(class) = contract_class(&item.kind) else {
        return (
            Verdict::NeedsMercury,
            format!("Mercury's plugin contract has no place for a {words}. Request to Mercury: add it."),
        );
    };
    match contract.get(class).map(String::as_str) {
        Some("unsupported") => (Verdict::Refused, format!("Mercury's own plugin contract marks '{class}' unsupported.")),
        Some(_) => (
            Verdict::NeedsMercury,
            format!(
                "Mercury's Python host takes '{class}' from register(ctx) plugins, but it cannot load an SDK plugin, and this address route carries tools only. Request to Mercury: load hermes_sdk plugins in mercury-python-host."
            ),
        ),
        None => (
            Verdict::NeedsMercury,
            format!("Mercury's plugin contract has no '{class}' class. Request to Mercury: add '{class}'."),
        ),
    }
}

/// The contribution kind that Mercury's host records for a registrar, if sdk-bridge knows it.
fn registrar_kind(name: &str) -> Option<&'static str> {
    let kind = match name {
        "register_tool" => "tool",
        "register_command" => "command",
        "register_hook" => "hook",
        "register_platform" => "platform",
        "register_context_reference" => "context_reference",
        "register_system_prompt_section" => "system_prompt_section",
        "register_memory_provider" | "register_provider" => "provider",
        _ => return None,
    };
    Some(kind)
}

fn judge_registrar(item: &Item, described: &Described) -> (Verdict, String) {
    if let Some(error) = &described.load_error {
        return (Verdict::Refused, format!("Mercury's Python host refused to load the plugin: {error}"));
    }
    if described.unsupported.iter().any(|u| u == &item.name) {
        return (
            Verdict::NeedsMercury,
            format!("Mercury accepted the call and registered nothing. Request to Mercury: support {}.", item.name),
        );
    }
    if registrar_kind(&item.name).is_some_and(|kind| described.kinds.iter().any(|k| k == kind)) {
        return (
            Verdict::NotProven,
            "Mercury registered it. No test-kit case compares it with stock Hermes yet.".to_owned(),
        );
    }
    let classes: Vec<&str> = described.unsupported.iter().filter(|u| u.starts_with("class:")).map(String::as_str).collect();
    if !classes.is_empty() {
        return (
            Verdict::NeedsMercury,
            format!("Mercury registered nothing for it and reports unsupported: {}. Request to Mercury: support {}.", classes.join(", "), item.name),
        );
    }
    (Verdict::NotProven, "Mercury took the call, but sdk-bridge could not see what it registered.".to_owned())
}

pub fn judge(items: &[Item], contract: &Contract, described: &Described, proof: &Proof) -> Vec<Judged> {
    items
        .iter()
        .map(|item| {
            let (verdict, reason) = match item.kind.as_str() {
                "tool" => judge_tool(item, proof),
                "registrar" => judge_registrar(item, described),
                _ => judge_declaration(item, contract),
            };
            Judged { kind: item.kind.clone(), name: item.name.clone(), verdict, reason, requires_env: item.requires_env.clone() }
        })
        .collect()
}

/// What `check` and `prepare` print.
pub struct Report {
    pub plugin: String,
    pub kind: String,
    pub error: Option<String>,
    pub judged: Vec<Judged>,
}

/// Text from the plugin, made safe to print: control characters and the characters that change
/// the direction or visibility of text become '?'. A plugin cannot move the cursor or hide text.
pub fn clean(text: &str) -> String {
    text.chars().map(|c| if unsafe_char(c) { '?' } else { c }).collect()
}

/// Like `clean`, but line breaks stay.
pub fn clean_lines(text: &str) -> String {
    text.chars().map(|c| if c != '\n' && unsafe_char(c) { '?' } else { c }).collect()
}

fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub fn render(report: &Report) -> String {
    let mut out = String::new();
    let kind = match report.kind.as_str() {
        "sdk" => "merged-SDK plugin (exports a hermes_sdk.Plugin named 'plugin')",
        "register" => "register(ctx) plugin (sdk-bridge does not serve these; Mercury loads them only from its own plugin catalog)",
        _ => "not recognised",
    };
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    line(format!("Plugin: {}", clean(&report.plugin)));
    line(format!("Kind:   {kind}"));
    if let Some(error) = &report.error {
        line(format!("Problem: {}", clean(error)));
    }
    line(String::new());
    for judged in &report.judged {
        let mut text = String::new();
        if write!(text, "  {:<18} {} '{}'", judged.verdict.word(), clean(&kind_words(&judged.kind)), clean(&judged.name)).is_err() {
            text = clean(&judged.label());
        }
        if !judged.reason.is_empty() {
            text.push_str(": ");
            text.push_str(&clean(&judged.reason));
        }
        line(text);
    }
    if report.judged.is_empty() {
        line("  (nothing found)".to_owned());
    }
    let served = report.judged.iter().filter(|j| j.serves()).count();
    line(String::new());
    line(format!(
        "Summary: {served} tool(s) can be served; {} other thing(s) cannot.",
        report.judged.len() - served
    ));
    line("\"works\" means: in the sdk-bridge test kit, the SDK TestHost, stock Hermes and Mercury gave the same result, and a deliberate break failed.".to_owned());
    line("These verdicts say what can work. They are not a security scan.".to_owned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Item {
        Item { kind: "tool".into(), name: name.into(), availability: "none".into(), ..Default::default() }
    }

    fn contract() -> Contract {
        [("hook", "supported"), ("command", "supported"), ("model_provider", "unsupported")]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn one(item: Item) -> Judged {
        judge(&[item], &contract(), &Described::default(), &PROVEN).remove(0)
    }

    #[test]
    fn tool_shapes_get_the_right_word() {
        assert_eq!(one(tool("plain")).verdict, Verdict::Works);
        let services = Item { availability: "services".into(), ..tool("s") };
        assert_eq!(one(services).verdict, Verdict::Refused);
        let context = Item { context: true, ..tool("c") };
        assert_eq!(one(context).verdict, Verdict::WorksWithLimits);
        let env = Item { requires_env: vec!["API_KEY".into()], ..tool("e") };
        let judged = one(env);
        assert_eq!(judged.verdict, Verdict::WorksWithLimits);
        assert!(judged.reason.contains("API_KEY"));
        assert!(judged.serves());
        let asynchronous = Item { is_async: true, ..tool("a") };
        assert_eq!(one(asynchronous).verdict, Verdict::NotProven, "the SDK refuses async tools; none was proven");
    }

    #[test]
    fn a_tool_whose_code_reads_host_services_is_refused_and_says_why() {
        let reads = Item { context: true, services: vec!["services".into()], ..tool("save_note") };
        let judged = one(reads);
        assert_eq!(judged.verdict, Verdict::Refused);
        assert!(!judged.serves(), "prepare must not serve it");
        assert!(judged.reason.contains("call.services") && judged.reason.contains("data_dir"), "{}", judged.reason);
        assert!(judged.reason.contains("without running it"), "{}", judged.reason);
        let context_only = one(Item { context: true, ..tool("label") });
        assert_eq!(context_only.verdict, Verdict::WorksWithLimits);
        assert!(context_only.reason.contains("no data_dir") && context_only.reason.contains("found none"), "{}", context_only.reason);
        assert!(context_only.reason.contains("decorated helpers"), "the verdict says what check misses: {}", context_only.reason);
        let unread = one(Item { context: true, code_unread: true, ..tool("label") });
        assert_eq!(unread.verdict, Verdict::WorksWithLimits);
        assert!(unread.reason.contains("could not read its source"), "{}", unread.reason);
    }

    #[test]
    fn each_host_service_names_its_own_error() {
        let session = one(Item { context: true, services: vec!["session".into()], ..tool("ask") });
        assert_eq!(session.verdict, Verdict::Refused);
        assert!(session.reason.contains("No session bound to this invocation"), "{}", session.reason);
        assert!(!session.reason.contains("No profile services bound"), "{}", session.reason);
        let services = one(Item { context: true, services: vec!["services".into()], ..tool("save") });
        assert!(services.reason.contains("No profile services bound to this invocation"), "{}", services.reason);
        assert!(!services.reason.contains("No session bound"), "{}", services.reason);
    }

    #[test]
    fn an_unproven_shape_is_never_called_works() {
        let none = Proof { plain: true, is_async: false, context: true, zero_check: true, requires_env: true };
        let item = Item { is_async: true, ..tool("a") };
        let judged = judge(&[item], &contract(), &Described::default(), &none).remove(0);
        assert_eq!(judged.verdict, Verdict::NotProven);
        assert!(judged.reason.contains("an async tool"));
    }

    #[test]
    fn declarations_follow_mercury_s_own_contract() {
        let hook = one(Item { kind: "hook".into(), name: "tool.before".into(), ..Default::default() });
        assert_eq!(hook.verdict, Verdict::NeedsMercury);
        assert!(hook.reason.contains("load hermes_sdk plugins"));
        let model = one(Item { kind: "model_provider".into(), name: "m".into(), ..Default::default() });
        assert_eq!(model.verdict, Verdict::Refused);
        let middleware = one(Item { kind: "middleware".into(), name: "llm_request".into(), ..Default::default() });
        assert_eq!(middleware.verdict, Verdict::NeedsMercury);
        assert!(middleware.reason.contains("no place"));
        let skill = one(Item { kind: "extension:Skill".into(), name: "s".into(), ..Default::default() });
        assert!(skill.reason.contains("no 'skill' class"), "{}", skill.reason);
        let unknown = one(Item { kind: "unknown".into(), name: "_new_field".into(), ..Default::default() });
        assert_eq!(unknown.verdict, Verdict::Refused);
        assert!(!unknown.serves());
        let provider = one(Item { kind: "provider:MyTerm,TerminalEnvironmentProvider".into(), name: "MyTerm".into(), ..Default::default() });
        assert!(provider.reason.contains("terminal_provider"), "{}", provider.reason);
    }

    #[test]
    fn registrars_follow_what_mercury_reported() {
        let described = Described { load_error: None, unsupported: vec!["register_cli_command".into()], kinds: vec!["tool".into()] };
        let items = [
            Item { kind: "registrar".into(), name: "register_tool".into(), ..Default::default() },
            Item { kind: "registrar".into(), name: "register_cli_command".into(), ..Default::default() },
        ];
        let judged = judge(&items, &contract(), &described, &PROVEN);
        assert_eq!(judged[0].verdict, Verdict::NotProven);
        assert_eq!(judged[1].verdict, Verdict::NeedsMercury);
        assert!(judged[1].reason.contains("register_cli_command"));
        let failed = Described { load_error: Some("ImportError: x".into()), ..Default::default() };
        assert_eq!(judge(&items, &contract(), &failed, &PROVEN)[0].verdict, Verdict::Refused);
    }

    #[test]
    fn the_report_names_every_item_and_explains_works() {
        let report = Report { plugin: "p".into(), kind: "sdk".into(), error: None, judged: judge(&[tool("echo")], &contract(), &Described::default(), &PROVEN) };
        let text = render(&report);
        assert!(text.contains("works              tool 'echo'"), "{text}");
        assert!(text.contains("1 tool(s) can be served; 0 other"));
        assert!(text.contains("TestHost"));
        assert!(text.contains("not a security scan"));
    }

    #[test]
    fn plugin_text_cannot_carry_control_characters() {
        let item = Item { kind: "unknown".into(), name: "x\u{1b}[2J\u{202e}y\nz".into(), ..Default::default() };
        let report = Report {
            plugin: "p\u{7}".into(),
            kind: "sdk".into(),
            error: Some("bad\u{1b}[31m".into()),
            judged: judge(&[item], &contract(), &Described::default(), &PROVEN),
        };
        let text = render(&report);
        assert!(!text.chars().any(|c| c != '\n' && unsafe_char(c)), "{text:?}");
        assert!(text.contains("x?[2J?y?z"), "{text:?}");
        assert_eq!(clean_lines("a\nb\u{1b}"), "a\nb?");
    }

    #[test]
    fn the_register_text_does_not_say_that_mercury_installs_these_plugins() {
        let report = Report { plugin: "p".into(), kind: "register".into(), error: None, judged: Vec::new() };
        let text = render(&report);
        assert!(!text.contains("installs these itself"), "{text}");
        assert!(text.contains("only from its own plugin catalog"), "{text}");
    }

    /// `PROVEN` must match the kit: each proven shape has a kit case that claims it, and no case
    /// claims a shape that is not proven. The kit run then proves each claiming case.
    #[test]
    fn proven_shapes_match_the_kit_cases() {
        let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("kit/cases");
        let mut claimed = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&cases).unwrap() {
            let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(entry.unwrap().path().join("case.json")).unwrap()).unwrap();
            for shape in spec.get("proves").and_then(serde_json::Value::as_array).into_iter().flatten() {
                assert_ne!(spec["prepare"], "refused", "a refused case proves nothing");
                claimed.insert(shape.as_str().unwrap().to_owned());
            }
        }
        let proven: std::collections::BTreeSet<String> = [
            ("plain", PROVEN.plain),
            ("is_async", PROVEN.is_async),
            ("context", PROVEN.context),
            ("zero_check", PROVEN.zero_check),
            ("requires_env", PROVEN.requires_env),
        ]
        .iter()
        .filter(|(_, yes)| *yes)
        .map(|(name, _)| (*name).to_owned())
        .collect();
        assert_eq!(claimed, proven);
    }
}
