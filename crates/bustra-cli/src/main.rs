use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "bustra",
    version,
    about = "Headless-first CAN analysis and simulation"
)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
}
