use super::*;

impl EvalDeclaration {
    pub(crate) fn profile_mut(&mut self) -> &mut Profile {
        &mut self.body.profile
    }
}
