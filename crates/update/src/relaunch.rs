use std::io;
use std::process::{Command, Stdio};

const WAIT_THEN_RUN: &str = r#"pid=$1
shift
tries=0
while kill -0 "$pid" 2>/dev/null; do
  case $(ps -o stat= -p "$pid" 2>/dev/null) in Z*) break ;; esac
  tries=$((tries + 1))
  [ "$tries" -ge 600 ] && break
  sleep 0.1
done
exec "$@""#;

pub(crate) fn run_after_exit(pid: u32, command: &Command) -> io::Result<()> {
    let mut helper = Command::new("/bin/sh");
    helper.arg("-c").arg(WAIT_THEN_RUN).arg("rushes-relaunch").arg(pid.to_string());
    helper.arg(command.get_program()).args(command.get_args());
    helper.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        helper.process_group(0);
    }
    helper.spawn().map(drop)
}
