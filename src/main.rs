//! sdk-bridge: lets Mercury use the tools of a plugin made with the merged Nous plugin SDK.
//!
//! `check` says, for each thing the plugin declares, whether it works here.
//! `prepare` writes a new folder with the plugin, a small bridge, the SDK and its packages.
//! `serve` runs Mercury's own Python host behind a tool server on 127.0.0.1 only.
//!
//! Mercury adds the server in its normal settings (a name, the address and the token).
//! Mercury does not check a plugin that comes in this way, so this program does its own checks
//! (token, loopback only, no browser origin, size limit, deadlines, sealed fingerprint, process
//! group) and says so. Plugin code runs with the user's rights: this is not a sandbox.

mod fingerprint;
mod fsutil;
mod group;
mod host;
mod http;
mod inspect;
mod prepare;
mod rpc;
mod seal;
mod serve;
mod token;
mod verdict;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
sdk-bridge: use the tools of a merged Nous SDK plugin in Mercury.

  sdk-bridge check   <plugin dir> --sdk <Hermes checkout> --host <mercury-python-host> [--wheels <dir>]
  sdk-bridge prepare <plugin dir> --sdk <Hermes checkout> --host <mercury-python-host> --out <new dir>
                     [--wheels <dir>] [--tools-only] [--allow-unproven]
  sdk-bridge serve   <prepared dir> [--port <number>] [--pass-env <NAME>]... [--new-token] [--show-token]

check    Says, for each thing the plugin declares, if it works here. It imports the plugin (its code
         runs), writes only to a scratch folder, and is not a security scan.
prepare  Writes a NEW folder. The original plugin is not changed.
serve    Starts the tool server on 127.0.0.1 and prints what to type into Mercury's settings.

--host <program>    Mercury's mercury-python-host: its full path, or its name when it is on PATH.
--wheels <dir>      Install pydantic from these wheel files only (no package index, no network).
                    Without it, pydantic comes from the network, pinned by version and SHA-256.
--tools-only        Prepare the tools even if the plugin declares other things. They are listed as left out.
--allow-unproven    Also serve tools of a shape that no test proves yet.
--pass-env <NAME>   Give the plugin this environment variable. Nothing else passes; repeat for more.
--new-token         Make a new token before serving (for example after the port was taken).
--show-token        Also print the token. By default serve prints only the path of the token file.

The seal key of prepared folders is kept in $SDK_BRIDGE_STATE, else $XDG_STATE_HOME/sdk-bridge,
else ~/.local/state/sdk-bridge.

Warning: check and prepare import the plugin, and serve runs it. Plugin code runs with your rights.
This is not a sandbox. Mercury does not check a plugin that comes in through a tool server address.
";

/// The parsed command line.
struct Args {
    command: String,
    target: PathBuf,
    sdk: Option<PathBuf>,
    host: Option<PathBuf>,
    out: Option<PathBuf>,
    wheels: Option<PathBuf>,
    port: u16,
    tools_only: bool,
    allow_unproven: bool,
    pass_env: Vec<String>,
    new_token: bool,
    show_token: bool,
}

fn parse(raw: &[String]) -> Result<Args, String> {
    let mut words = raw.iter();
    let command = words.next().ok_or("Name a command: check, prepare or serve.")?.clone();
    let target = PathBuf::from(words.next().ok_or("Name the plugin folder (or the prepared folder for serve).")?);
    let mut args = Args {
        command,
        target,
        sdk: None,
        host: None,
        out: None,
        wheels: None,
        port: 0,
        tools_only: false,
        allow_unproven: false,
        pass_env: Vec::new(),
        new_token: false,
        show_token: false,
    };
    while let Some(word) = words.next() {
        let mut value = || words.next().ok_or(format!("{word} needs a value."));
        match word.as_str() {
            "--sdk" => args.sdk = Some(PathBuf::from(value()?)),
            "--host" => args.host = Some(PathBuf::from(value()?)),
            "--out" => args.out = Some(PathBuf::from(value()?)),
            "--wheels" => args.wheels = Some(PathBuf::from(value()?)),
            "--port" => {
                let port: u16 = value()?.parse().map_err(|_| "--port needs a number from 1 to 65535.".to_owned())?;
                if port == 0 {
                    return Err("--port needs a number from 1 to 65535.".to_owned());
                }
                args.port = port;
            }
            "--pass-env" => {
                let name = value()?;
                host::check_name(name)?;
                if !args.pass_env.contains(name) {
                    args.pass_env.push(name.clone());
                }
            }
            "--tools-only" => args.tools_only = true,
            "--allow-unproven" => args.allow_unproven = true,
            "--new-token" => args.new_token = true,
            "--show-token" => args.show_token = true,
            other => return Err(format!("Unknown option: {other}")),
        }
    }
    Ok(args)
}

fn need<'a>(value: Option<&'a PathBuf>, flag: &str) -> Result<&'a Path, String> {
    value.map(PathBuf::as_path).ok_or(format!("{flag} is required for this command."))
}

/// The host program: a full path, or a name on PATH.
fn host_program(args: &Args) -> Result<PathBuf, String> {
    fsutil::program(need(args.host.as_ref(), "--host")?)
}

fn inputs<'a>(args: &'a Args, host: &'a Path) -> Result<inspect::Inputs<'a>, String> {
    Ok(inspect::Inputs {
        plugin: &args.target,
        sdk: need(args.sdk.as_ref(), "--sdk")?,
        host,
        wheels: args.wheels.as_deref(),
    })
}

fn run(args: &Args) -> Result<(), String> {
    match args.command.as_str() {
        "check" => {
            let host = host_program(args)?;
            let report = inspect::check(&inputs(args, &host)?)?;
            print!("{}", verdict::render(&report));
            Ok(())
        }
        "prepare" => {
            let options = prepare::Options { tools_only: args.tools_only, allow_unproven: args.allow_unproven };
            let host = host_program(args)?;
            prepare::prepare(&inputs(args, &host)?, need(args.out.as_ref(), "--out")?, &options, &seal::state_dir()?)
        }
        "serve" => {
            let options = serve::Options {
                port: args.port,
                pass_env: &args.pass_env,
                new_token: args.new_token,
                show_token: args.show_token,
            };
            serve::serve(&args.target, &options, &seal::state_dir()?)
        }
        other => Err(format!("Unknown command: {other}")),
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // The guard process that `serve` starts for itself (see `group`). Not for users.
    if raw.first().is_some_and(|w| w == "__guard") {
        return match group::guard(raw.get(1)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("sdk-bridge guard: {message}");
                ExitCode::FAILURE
            }
        };
    }
    if raw.is_empty() || raw.iter().any(|w| w == "--help" || w == "-h") {
        print!("{USAGE}");
        return if raw.is_empty() { ExitCode::from(2) } else { ExitCode::SUCCESS };
    }
    match parse(&raw).and_then(|args| run(&args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("sdk-bridge: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn options_parse_and_unknown_ones_are_refused() {
        let args = parse(&words("prepare p --sdk s --host h --out o --tools-only --allow-unproven")).unwrap();
        assert_eq!(args.command, "prepare");
        assert!(args.tools_only && args.allow_unproven);
        assert_eq!(args.out.unwrap().to_string_lossy(), "o");
        assert!(parse(&words("check p --frobnicate")).is_err());
        assert!(parse(&words("serve o --port 99999")).is_err());
        assert!(parse(&words("serve o --port 0")).is_err());
        assert!(parse(&words("serve o --port")).is_err());
        assert_eq!(parse(&words("serve o --port 8123")).unwrap().port, 8123);
    }

    #[test]
    fn only_named_variables_pass_and_names_are_checked() {
        let args = parse(&words("serve o --pass-env API_KEY --pass-env OTHER --pass-env API_KEY --new-token --show-token")).unwrap();
        assert_eq!(args.pass_env, ["API_KEY", "OTHER"]);
        assert!(args.new_token && args.show_token);
        assert!(parse(&words("serve o")).unwrap().pass_env.is_empty(), "nothing passes unless named");
        assert!(parse(&words("serve o --pass-env HOME")).is_err());
        assert!(parse(&words("serve o --pass-env 9X")).is_err());
        assert!(parse(&words("serve o --pass-env")).is_err());
    }
}
