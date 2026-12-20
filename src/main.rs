#![windows_subsystem = "windows"]

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use codex_statusbar_rs::app::{self, AppOptions};
use codex_statusbar_rs::console::attach_parent_console;
use codex_statusbar_rs::rollout;
use codex_statusbar_rs::route::{Layout, PollIntervals, canonical_uuid};
use codex_statusbar_rs::session::{SessionTracker, run_headless};

const USAGE: &str = "\
codex-statusbar-rs

用法:
  codex-statusbar-rs                                 启动状态栏与托盘
  codex-statusbar-rs --replay <jsonl>                离线回放一份 rollout 日志并输出逐轮指标
  codex-statusbar-rs --no-overlay [--duration <秒>]  无界面诊断当前会话，结束后输出指标块
  codex-statusbar-rs --thread <UUID> …               固定跟随指定会话
  codex-statusbar-rs --codex-home <目录> …           指定 Codex 数据根目录（默认 CODEX_HOME 或 %USERPROFILE%\\.codex）
  codex-statusbar-rs --offset-y <像素> …             界面模式下把状态条垂直偏移若干像素（仅本次运行，用于与旧版并排对照）
";

#[derive(Debug, Default)]
struct Options {
    replay: Option<PathBuf>,
    no_overlay: bool,
    duration: Option<u64>,
    thread: Option<String>,
    codex_home: Option<PathBuf>,
    offset_y: Option<i32>,
}

fn take_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .filter(|value| !value.is_empty() && !value.starts_with("--"))
        .ok_or_else(|| format!("{flag} 需要一个值"))
}

enum Parsed {
    Help,
    Options(Options),
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Parsed, String> {
    let mut options = Options::default();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--replay" => {
                options.replay = Some(PathBuf::from(take_value(&mut args, "--replay")?));
            }
            "--no-overlay" => options.no_overlay = true,
            "--duration" => {
                let value = take_value(&mut args, "--duration")?;
                options.duration = Some(
                    value
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|seconds| *seconds > 0)
                        .ok_or_else(|| String::from("--duration 需要正整数秒"))?,
                );
            }
            "--thread" => {
                let value = take_value(&mut args, "--thread")?;
                options.thread = Some(
                    canonical_uuid(value.trim())
                        .ok_or_else(|| String::from("--thread 需要标准 36 位 UUID"))?,
                );
            }
            "--codex-home" => {
                options.codex_home = Some(PathBuf::from(take_value(&mut args, "--codex-home")?));
            }
            "--offset-y" => {
                let value = take_value(&mut args, "--offset-y")?;
                options.offset_y = Some(
                    value
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|offset| (-2000..=2000).contains(offset))
                        .ok_or_else(|| String::from("--offset-y 需要 -2000 到 2000 之间的整数"))?,
                );
            }
            "--help" | "-h" => return Ok(Parsed::Help),
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let online = options.no_overlay || options.thread.is_some() || options.codex_home.is_some();
    if options.replay.is_some()
        && (online || options.offset_y.is_some() || options.duration.is_some())
    {
        return Err(String::from("--replay 不能与在线或界面参数同时使用"));
    }
    if options.no_overlay && options.offset_y.is_some() {
        return Err(String::from("--offset-y 只用于界面模式"));
    }
    if !options.no_overlay && options.duration.is_some() {
        return Err(String::from("--duration 只用于 --no-overlay"));
    }
    Ok(Parsed::Options(options))
}

fn run_no_overlay(options: &Options, out: &mut impl Write) -> ExitCode {
    let layout = Layout::resolve(options.codex_home.as_deref());
    let mut tracker = SessionTracker::new(layout, options.thread.clone(), PollIntervals::default());
    let snapshot = run_headless(
        &mut tracker,
        options.duration.map(Duration::from_secs),
        Duration::from_millis(250),
        |_| {},
    );
    let _ = writeln!(out, "{}", snapshot.diagnostic_block());
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let options = match parse_options(env::args().skip(1)) {
        Ok(Parsed::Help) => {
            attach_parent_console();
            let _ = writeln!(std::io::stdout(), "{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Options(options)) => options,
        Err(message) => {
            attach_parent_console();
            let mut stderr = std::io::stderr();
            let _ = writeln!(stderr, "error: {message}");
            let _ = writeln!(stderr, "{USAGE}");
            return ExitCode::from(2);
        }
    };
    if options.replay.is_none() && !options.no_overlay {
        return ExitCode::from(app::run(AppOptions {
            thread: options.thread,
            codex_home: options.codex_home,
            offset_y: options.offset_y.unwrap_or(0),
        }) as u8);
    }
    attach_parent_console();
    let mut stdout = std::io::stdout().lock();
    if let Some(path) = &options.replay {
        if let Err(error) = rollout::replay(path, &mut stdout) {
            let _ = writeln!(
                std::io::stderr(),
                "error: 无法回放日志 ({:?})",
                error.kind()
            );
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    run_no_overlay(&options, &mut stdout)
}
