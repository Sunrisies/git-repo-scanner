// 保留 Rust 1.85 MSRV：let-chains 到 1.88 才稳定，因此这里不合并嵌套 if。
#![allow(clippy::collapsible_if)]

mod app;
mod cli;
mod compare;
mod doctor;
mod filter;
mod gitcmd;
mod github;
mod languages;
mod missing;
mod model;
mod output;
mod remote;
mod report;
mod scan;
mod size;

use cli::{ParseOutcome, parse_args, print_help, print_version, validate_roots};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(ParseOutcome::Help) => print_help(),
        Ok(ParseOutcome::Version) => print_version(),
        Ok(ParseOutcome::Run(opts)) => {
            if opts.needs_roots() {
                if let Err(msg) = validate_roots(&opts.roots) {
                    eprintln!("{msg}");
                    std::process::exit(2);
                }
            }
            if let Err(msg) = app::run(opts) {
                eprintln!("错误：{msg}");
                std::process::exit(1);
            }
        }
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}
