#[cfg(test)]
mod conversation_host_exec {
    use super::super::{ExeWatch, ExecGate};
    use crate::cli::lib::home::files_for_dir;
    use crate::cli::lib::turn_pool::NewTurns;
    use std::fs;
    use telar_scratch::scratch;

    struct Gate {
        held: bool,
        calls: Vec<&'static str>,
    }

    impl ExecGate for Gate {
        fn park(&mut self) -> bool {
            self.calls.push("park");
            self.held
        }

        fn close_conversation(&mut self) {
            self.calls.push("close");
        }
    }

    #[test]
    fn a_held_pass_keeps_the_conversation_and_only_an_exec_closes_it() {
        let root = scratch("conv-exec").unwrap();
        let exe = root.join("telar");
        fs::write(&exe, "not executable").unwrap();
        let files = files_for_dir(&root).unwrap();
        let mut watch = ExeWatch {
            exe: exe.display().to_string(),
            name: String::from("telar"),
            seen: files.file_identity("telar").unwrap(),
            files,
            argv: vec![exe.display().to_string()],
            reported: None,
        };
        fs::write(root.join("next"), "replaced").unwrap();
        fs::rename(root.join("next"), &exe).unwrap();
        let mut err = Vec::new();
        let mut held = Gate {
            held: true,
            calls: Vec::new(),
        };
        let next = watch.reexec_if_replaced(&mut err, &mut held).unwrap();
        assert_eq!((next, held.calls), (NewTurns::Hold, vec!["park"]));
        let mut free = Gate {
            held: false,
            calls: Vec::new(),
        };
        let next = watch.reexec_if_replaced(&mut err, &mut free).unwrap();
        assert_eq!((next, free.calls), (NewTurns::Start, vec!["park", "close"]));
        assert!(String::from_utf8_lossy(&err).contains("HOST_REEXEC_FAILED"));
    }
}
