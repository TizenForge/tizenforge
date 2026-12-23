fn main() {
    dotenvy::dotenv().ok();
    let args = tizenforge::cli::parse();
    match tizenforge::cli::dispatch(args) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("{} {error}", tizenforge::setup::ui::error_label());
            std::process::exit(error.exit_code());
        }
    }
}
