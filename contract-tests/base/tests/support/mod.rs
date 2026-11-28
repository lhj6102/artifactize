use std::{future::Future, path::Path};

use artifactize_foundation::platform::private::{PrivateTempDir, private_tempdir_in};

pub mod platform;

pub fn temp_in(parent: &Path) -> PrivateTempDir {
    private_tempdir_in("base-contract-", parent).expect("create owned fixture directory")
}

pub fn run<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("create fixture runtime")
        .block_on(future)
}
