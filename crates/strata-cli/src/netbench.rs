mod netbench {
    pub mod codec_replay;
    pub mod edge;
    pub mod report;
    pub mod server;
    pub mod swarm;
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        return Err("usage: strata-netbench <codec-replay|server|edge|swarm|report> ...".into());
    };
    match cmd.as_str() {
        "codec-replay" => netbench::codec_replay::run(rest),
        "server" => netbench::server::run(rest),
        "edge" => netbench::edge::run(rest),
        "swarm" => netbench::swarm::run(rest),
        "report" => netbench::report::run(rest),
        _ => Err(format!("unknown subcommand {cmd}")),
    }
}
