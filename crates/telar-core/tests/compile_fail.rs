#[cfg(test)]
mod tests {
    #[test]
    fn module_surfaces_and_trail_trust_hold_at_compile_time() {
        let cases = trybuild::TestCases::new();
        cases.compile_fail("tests/surface/*.rs");
        cases.compile_fail("tests/trail_trust/*.rs");
    }
}
