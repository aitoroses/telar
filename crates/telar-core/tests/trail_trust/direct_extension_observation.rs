use telar_core::trail::ExtensionObservation;

fn main() {
    let obs = ExtensionObservation {
        step_index: 0,
    };
    drop(obs);
}
