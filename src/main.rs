//! The `propel` (and `ppl`) binary: everything is in the library (`propel::run`).

fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(propel::main_entry())
}
