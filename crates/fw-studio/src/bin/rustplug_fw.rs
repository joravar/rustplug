//! Standalone Pure-Rust RT-950 Pro Firmware Builder & `.btf`/`.ffw` Packager CLI (`rustplug-fw`).

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::path::{Path, PathBuf};
    use rustplug_fw_studio::packager::{
        build_arm_firmware, bundle_ssb_into_ffw, generate_spi_parts, inspect_btf, inspect_ffw,
        pack_btf, pack_ffw, FirmwareFlavour,
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    fn usage() -> ! {
        eprintln!(
            "RustPlug Firmware Builder & Packager (pure Rust)\n\
             Usage:\n\
             \x20 rustplug-fw build <tx|rx|tx-bench|bringup|reader|restorer> [--ferrite-dir DIR] [--out-dir DIR]\n\
             \x20 rustplug-fw mkparts <BUILD_ID> <OUT_DIR>\n\
             \x20 rustplug-fw pack-btf <IN.bin> <OUT.btf>\n\
             \x20 rustplug-fw pack-ffw <IN.btf> <OUT.ffw> --build <ID> --version <VER> --kind <KIND>\n\
             \x20 rustplug-fw check <FILE.ffw|FILE.btf> [--dev-unsigned]\n\
             \x20 rustplug-fw add-ssb <IN.ffw> <STOCK.BTF> <OUT.ffw>"
        );
        std::process::exit(2);
    }

    let Some(sub) = args.first().map(String::as_str) else {
        usage();
    };

    match sub {
        "build" => {
            let kind = args.get(1).map(String::as_str).unwrap_or("tx");
            let flavour = match kind {
                "tx" => FirmwareFlavour::Tx,
                "rx" | "receive" => FirmwareFlavour::RxOnly,
                "tx-bench" | "txbench" => FirmwareFlavour::TxBench,
                "bringup" => FirmwareFlavour::Bringup,
                "reader" => FirmwareFlavour::Reader,
                "restorer" => FirmwareFlavour::Restorer,
                _ => usage(),
            };
            let mut ferrite_dir = PathBuf::from("upstream/ferrite");
            let mut out_dir = PathBuf::from("target/firmware");
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--ferrite-dir" => {
                        ferrite_dir = PathBuf::from(args.get(i + 1).unwrap_or_else(|| usage()));
                        i += 2;
                    }
                    "--out-dir" => {
                        out_dir = PathBuf::from(args.get(i + 1).unwrap_or_else(|| usage()));
                        i += 2;
                    }
                    _ => usage(),
                }
            }
            match build_arm_firmware(flavour, &ferrite_dir) {
                Ok(art) => {
                    std::fs::create_dir_all(&out_dir).expect("create out_dir");
                    let btf_path = out_dir.join(format!("{}.btf", flavour.file_stem()));
                    std::fs::write(&btf_path, &art.btf).expect("write .btf");
                    println!(
                        "Built {}: {} (SHA-256 {})",
                        btf_path.display(),
                        art.btf_check.describe,
                        art.btf_sha256
                    );
                    if let (Some(ffw_bytes), Some(sha)) = (&art.ffw, &art.ffw_sha256) {
                        let ffw_path = out_dir.join(format!("{}.ffw", flavour.file_stem()));
                        std::fs::write(&ffw_path, ffw_bytes).expect("write .ffw");
                        println!(
                            "Packed {}: v{} build {} ({} SPI parts, SHA-256 {})",
                            ffw_path.display(),
                            art.version,
                            art.build_id,
                            art.parts.len(),
                            sha
                        );
                    }
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            }
        }
        "mkparts" => {
            if args.len() < 3 {
                usage();
            }
            let (build_id, out) = (&args[1], Path::new(&args[2]));
            let parts = generate_spi_parts(build_id).unwrap_or_else(|e| {
                eprintln!("Error: {e}");
                std::process::exit(1);
            });
            std::fs::create_dir_all(out).expect("create output dir");
            for p in &parts {
                std::fs::write(out.join(&p.file), &p.data).expect("write part");
                println!(
                    "{}: {} bytes ({}) at 0x{:06X}",
                    p.file,
                    p.data.len(),
                    p.magic,
                    p.addr
                );
            }
        }
        "pack-btf" => {
            if args.len() < 3 {
                usage();
            }
            let raw = std::fs::read(&args[1]).expect("read .bin");
            let btf = pack_btf(&raw);
            std::fs::write(&args[2], &btf).expect("write .btf");
            println!("Packed {} ({} bytes)", args[2], btf.len());
        }
        "pack-ffw" => {
            if args.len() < 3 {
                usage();
            }
            let btf = std::fs::read(&args[1]).expect("read .btf");
            let mut build = "local000".to_string();
            let mut version = "0.9.9".to_string();
            let mut kind = "tx".to_string();
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--build" => {
                        build = args.get(i + 1).cloned().unwrap_or_else(|| usage());
                        i += 2;
                    }
                    "--version" => {
                        version = args.get(i + 1).cloned().unwrap_or_else(|| usage());
                        i += 2;
                    }
                    "--kind" => {
                        kind = args.get(i + 1).cloned().unwrap_or_else(|| usage());
                        i += 2;
                    }
                    _ => usage(),
                }
            }
            let ffw_bytes = pack_ffw(&btf, &build, &version, &kind, None).unwrap_or_else(|e| {
                eprintln!("Error: {e}");
                std::process::exit(1);
            });
            std::fs::write(&args[2], &ffw_bytes).expect("write .ffw");
            println!("Packed {} ({} bytes)", args[2], ffw_bytes.len());
        }
        "check" => {
            if args.len() < 2 {
                usage();
            }
            let dev_unsigned = args.iter().any(|a| a == "--dev-unsigned");
            let bytes = std::fs::read(&args[1]).expect("read file");
            if args[1].to_ascii_lowercase().ends_with(".ffw") {
                match inspect_ffw(&bytes, dev_unsigned) {
                    Ok(f) => println!(
                        "OK: {} v{} build {} ({}, layout {}), {}: {} SPI parts",
                        f.manifest.model,
                        f.manifest.version,
                        f.manifest.build,
                        f.manifest.kind,
                        f.manifest.layout,
                        f.signed.as_deref().unwrap_or("UNSIGNED (dev)"),
                        f.parts.len()
                    ),
                    Err(problems) => {
                        eprintln!("Refused:\n  {}", problems.join("\n  "));
                        std::process::exit(1);
                    }
                }
            } else {
                let c = inspect_btf(&bytes);
                println!("{}", c.describe);
                if !c.problems.is_empty() {
                    eprintln!("Problems:\n  {}", c.problems.join("\n  "));
                    std::process::exit(1);
                }
            }
        }
        "add-ssb" => {
            if args.len() < 4 {
                usage();
            }
            let ffw_in = std::fs::read(&args[1]).expect("read .ffw");
            let stock = std::fs::read(&args[2]).expect("read stock .BTF");
            match bundle_ssb_into_ffw(&ffw_in, &stock) {
                Ok((out_bytes, note)) => {
                    std::fs::write(&args[3], &out_bytes).expect("write .ffw");
                    println!("{note}\nSaved {}", args[3]);
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => usage(),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
