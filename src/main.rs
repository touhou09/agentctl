//! agentctl: takes one local Markdown ticket to a reviewed commit. See docs/engine.md.

mod ai;
mod engine;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["run", ticket] => engine::run(ticket),
        ["status", ticket] => engine::status(ticket),
        _ => {
            eprintln!("usage: agentctl run <ticket>\n       agentctl status <ticket>");
            2
        }
    };
    std::process::exit(code);
}
