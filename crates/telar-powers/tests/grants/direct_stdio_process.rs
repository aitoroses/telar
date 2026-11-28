use telar_powers::process::GrantedStdioProcess;

fn main() {
    let proc_handle = GrantedStdioProcess {
        captured_stderr: String::new(),
    };
    drop(proc_handle);
}
