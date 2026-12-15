use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs::{self, DirBuilder};
use std::hash::{Hash, Hasher};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use wasmtime::{Engine, InstancePre, Module};

use crate::wasm;

pub type Sha256Hash = [u8; 32];

pub struct ModuleCache {
    modules: HashMap<Sha256Hash, InstancePre<()>>,
    dir: PathBuf,
    compat: u64,
}

impl ModuleCache {
    pub fn new(engine: &Engine, dir: PathBuf) -> std::io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let mut hasher = DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut hasher);
        Ok(Self { modules: HashMap::new(), dir, compat: hasher.finish() })
    }

    fn path(&self, sha: &Sha256Hash) -> PathBuf {
        let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("{hex}-{:016x}.cwasm", self.compat))
    }

    fn remember(&mut self, sha: Sha256Hash, module: &Module) -> wasmtime::Result<()> {
        self.modules.insert(sha, wasm::prepare(module)?);
        Ok(())
    }

    pub fn get_or_load(&mut self, engine: &Engine, sha: &Sha256Hash) -> wasmtime::Result<Option<&InstancePre<()>>> {
        if !self.modules.contains_key(sha) {
            let path = self.path(sha);
            if !path.exists() {
                return Ok(None);
            }
            // SAFETY: the cache directory is 0700 and only this worker writes to it.
            let module = unsafe { Module::deserialize_file(engine, &path)? };
            self.remember(*sha, &module)?;
        }
        Ok(self.modules.get(sha))
    }

    pub fn insert(&mut self, engine: &Engine, wasm: &[u8]) -> wasmtime::Result<Sha256Hash> {
        let sha: Sha256Hash = Sha256::digest(wasm).into();
        if self.get_or_load(engine, &sha)?.is_some() {
            return Ok(sha);
        }

        let module = Module::new(engine, wasm)?;

        let path = self.path(&sha);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, module.serialize()?)?;
        fs::rename(&tmp, &path)?;

        self.remember(sha, &module)?;
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("wasm4s-cache-{name}-{}", std::process::id())))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn module_is_found_by_its_sha256() {
        let engine = wasm::engine().unwrap();
        let dir = TempDir::new("memory");
        let mut cache = ModuleCache::new(&engine, dir.0.clone()).unwrap();
        let sha = cache.insert(&engine, include_bytes!("../modules/echo.wat")).unwrap();

        let pre = cache.get_or_load(&engine, &sha).unwrap().expect("module should be cached");
        assert_eq!(wasm::call(&engine, pre, "echo", b"cached").unwrap(), b"cached");
        assert!(cache.get_or_load(&engine, &[0u8; 32]).unwrap().is_none());
    }

    #[test]
    fn precompiled_module_survives_a_restart() {
        let engine = wasm::engine().unwrap();
        let dir = TempDir::new("restart");
        let sha = ModuleCache::new(&engine, dir.0.clone()).unwrap()
            .insert(&engine, include_bytes!("../modules/echo.wat")).unwrap();

        let mut restarted = ModuleCache::new(&engine, dir.0.clone()).unwrap();
        let pre = restarted.get_or_load(&engine, &sha).unwrap().expect("loaded from disk");
        assert_eq!(wasm::call(&engine, pre, "echo", b"from disk").unwrap(), b"from disk");
    }

    #[test]
    fn known_module_is_not_compiled_twice() {
        let engine = wasm::engine().unwrap();
        let dir = TempDir::new("twice");
        let mut cache = ModuleCache::new(&engine, dir.0.clone()).unwrap();
        let wat = include_bytes!("../modules/echo.wat");

        let sha = cache.insert(&engine, wat).unwrap();
        let written = std::fs::metadata(cache.path(&sha)).unwrap().modified().unwrap();
        cache.insert(&engine, wat).unwrap();
        assert_eq!(std::fs::metadata(cache.path(&sha)).unwrap().modified().unwrap(), written);
    }
}
