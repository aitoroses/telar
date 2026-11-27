use telar_core::trail::Entry;

fn main() {
    let entry = Entry {
        id: String::from("unchecked"),
    };
    drop(entry);
}
