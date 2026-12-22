use clap::Parser;

fn main() {
    dotenvy::dotenv().ok();
    let args = tizenforge::cli::Args::parse();
    match tizenforge::cli::dispatch(args) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
