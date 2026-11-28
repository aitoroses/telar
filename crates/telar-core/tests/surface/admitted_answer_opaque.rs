use telar_core::case::AdmittedAnswer;
use telar_core::protocol::ExactJson;

fn main() {
    let _ = AdmittedAnswer {
        value: ExactJson::Null,
    };
}
