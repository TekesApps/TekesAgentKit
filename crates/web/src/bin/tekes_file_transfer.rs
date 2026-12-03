//! Standalone per-request workspace file transfer child binary.

fn main() -> std::process::ExitCode {
    tekes_agent_web::run_file_transfer_worker_stdio()
}
