use std::{
    env,
    ffi::{OsStr, OsString},
    process::{Command, ExitCode},
};

const USAGE: &str = "用法：cargo xtask graph [cargo tree 选项]";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("graph") => graph(args),
        None | Some("--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn graph(args: impl Iterator<Item = OsString>) -> ExitCode {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    match Command::new(cargo)
        .args(["tree", "--locked", "--manifest-path", manifest])
        .args(args)
        .status()
    {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(error) => {
            eprintln!("无法运行 cargo tree：{error}");
            ExitCode::FAILURE
        }
    }
}
