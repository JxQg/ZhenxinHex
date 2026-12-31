//! No server startup, configuration lookup, logging or outbound connections.
use std::{
    env,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};
use zhenxin_server::diagnostics;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let usage = "用法：rating-audit --snapshot <已关闭、已迁移的本地 SQLite 隔离副本>";
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{usage}\n只读离线复算；标准输出为匿名汇总 JSON。请勿指向运行中的数据库。");
        return ExitCode::SUCCESS;
    }
    if args.len() != 2 || args[0] != "--snapshot" || args[1].is_empty() {
        eprintln!("{usage}");
        return ExitCode::from(2);
    }
    // Never echo arguments, database errors, malformed field contents or panic payloads.
    std::panic::set_hook(Box::new(|_| eprintln!("回测中止：无法处理该副本。")));
    let report = match diagnostics::audit(Path::new(&args[1])) {
        Ok(report) => report,
        Err(_) => {
            eprintln!("回测失败：请检查隔离副本、迁移状态、SQLite 伴随文件和输入完整性。");
            return ExitCode::FAILURE;
        }
    };
    let mut stdout = io::stdout().lock();
    if serde_json::to_writer_pretty(&mut stdout, &report).is_err()
        || writeln!(stdout).is_err()
        || stdout.flush().is_err()
    {
        return ExitCode::FAILURE;
    }
    if report["v1_verification"]["consistent"] == false
        || report["season_verification"]["consistent"] == false
    {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}
