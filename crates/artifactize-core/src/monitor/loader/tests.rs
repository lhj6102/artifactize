use super::Loader;

impl Loader {
    /// The SELECT statements read since the last call, for tests that count what a read costs.
    pub fn traced_statements(&self) -> Vec<String> {
        self.reader.traced_statements()
    }
}
