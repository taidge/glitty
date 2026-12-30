fn main() {
    println!("cargo:rustc-check-cfg=cfg(glitty_d3d11)");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        compile();
        println!("cargo:rustc-cfg=glitty_d3d11");
    }
}

// Compile on the Windows build host. Cross builds can still use wgpu.
#[cfg(windows)]
fn compile() {
    use windows::{
        Win32::Graphics::Direct3D::Fxc::D3DCompile,
        core::{PCSTR, s},
    };
    println!("cargo:rerun-if-changed=src/desktop/apace/grid.hlsl");
    let source = include_bytes!("src/desktop/apace/grid.hlsl");
    let dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (name, entry, target) in [
        ("quad.cso", s!("quad"), s!("vs_5_0")),
        ("shade.cso", s!("shade"), s!("ps_5_0")),
    ] {
        let (mut code, mut errors) = (None, None);
        // SAFETY: source and compiler-owned result blobs live through their reads.
        unsafe {
            if let Err(e) = D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                PCSTR::null(),
                None,
                None,
                entry,
                target,
                0,
                0,
                &mut code,
                Some(&mut errors),
            ) {
                if let Some(errors) = errors {
                    let message = std::slice::from_raw_parts(
                        errors.GetBufferPointer().cast(),
                        errors.GetBufferSize(),
                    );
                    panic!("{}", String::from_utf8_lossy(message));
                }
                panic!("{e}");
            }
            let code = code.unwrap();
            let bytes = std::slice::from_raw_parts::<u8>(
                code.GetBufferPointer().cast(),
                code.GetBufferSize(),
            );
            std::fs::write(dir.join(name), bytes).unwrap();
        }
    }
}
