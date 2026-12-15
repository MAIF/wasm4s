use wasmtime::{Config, Engine, InstanceAllocationStrategy, InstancePre, Linker, Module, Store};

pub fn engine() -> wasmtime::Result<Engine> {
    let mut config = Config::new();
    config.allocation_strategy(InstanceAllocationStrategy::pooling());
    Engine::new(&config)
}

pub fn prepare(module: &Module) -> wasmtime::Result<InstancePre<()>> {
    Linker::new(module.engine()).instantiate_pre(module)
}

pub fn call(engine: &Engine, pre: &InstancePre<()>, function: &str, input: &[u8]) -> wasmtime::Result<Vec<u8>> {
    let mut store = Store::new(engine, ());
    let instance = pre.instantiate(&mut store)?;

    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or_else(|| wasmtime::Error::msg("module does not export `memory`"))?;
    let alloc = instance.get_typed_func::<i32, i32>(&mut store, "oto_alloc")?;

    let ptr = alloc.call(&mut store, input.len() as i32)?;
    memory.write(&mut store, ptr as usize, input)?;

    let entry = instance.get_typed_func::<(i32, i32), i64>(&mut store, function)?;
    let packed = entry.call(&mut store, (ptr, input.len() as i32))? as u64;

    let out_ptr = (packed >> 32) as usize;
    let out_len = (packed & 0xffff_ffff) as usize;
    let output = memory
        .data(&store)
        .get(out_ptr..out_ptr + out_len)
        .ok_or_else(|| wasmtime::Error::msg("output is out of the module memory"))?;

    Ok(output.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_returns_its_input() {
        let engine = engine().unwrap();
        let module = Module::new(&engine, include_bytes!("../modules/echo.wat")).unwrap();
        let pre = prepare(&module).unwrap();
        assert_eq!(call(&engine, &pre, "echo", b"hello wasm").unwrap(), b"hello wasm");
        assert!(call(&engine, &pre, "missing", b"x").is_err());
    }
}
