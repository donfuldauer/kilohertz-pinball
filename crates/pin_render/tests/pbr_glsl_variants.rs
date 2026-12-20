//! Every PBR shader module a GL device can compile validates with naga and
//! translates to GLSL (GPU-free), with the writer flags wgpu's GL backend
//! uses, for each GLSL version a GL device of that class reports: GLSL ES
//! 3.00 (WebGL2 and GLES 3.0), GLSL ES 3.10 / 3.20 and desktop GLSL 4.30 /
//! 4.50 for devices with storage buffers, and desktop GLSL 3.30 without.
//! This catches GLSL-only translation failures (such as loading raw depth
//! from a depth texture) on every host, without a GL driver.

use naga::back::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use pin_render::pbr::{
    forward_entry_points, forward_source_for, forward_variants, shader_sources, uses_focus_texels,
    writes_sample_masks,
};

fn validated(name: &str, src: &str) -> (naga::Module, naga::valid::ModuleInfo) {
    let module = naga::front::wgsl::parse_str(src)
        .unwrap_or_else(|e| panic!("{name}: WGSL parse error:\n{}", e.emit_to_string(src)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: validation error:\n{}", e.emit_to_string(src)));
    (module, info)
}

/// GLSL versions a GL device reports: with storage buffers (GLES 3.1+ or
/// GL 4.3+) and without (GLES 3.0 / WebGL2, GL 3.3).
fn versions(storage: bool) -> Vec<glsl::Version> {
    if storage {
        vec![
            glsl::Version::Embedded {
                version: 310,
                is_webgl: false,
            },
            glsl::Version::Embedded {
                version: 320,
                is_webgl: false,
            },
            glsl::Version::Desktop(430),
            glsl::Version::Desktop(450),
        ]
    } else {
        vec![
            glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            glsl::Version::Embedded {
                version: 300,
                is_webgl: false,
            },
            glsl::Version::Desktop(330),
        ]
    }
}

/// Translates every entry point of `src` to GLSL `version`; returns the
/// number of entry points written.
fn translate(name: &str, src: &str, version: glsl::Version) -> usize {
    let (module, info) = validated(name, src);
    let mut flags =
        glsl::WriterFlags::ADJUST_COORDINATE_SPACE | glsl::WriterFlags::FORCE_POINT_SIZE;
    let mut written = 0;
    for shadow_lod in [false, true] {
        flags.set(glsl::WriterFlags::TEXTURE_SHADOW_LOD, shadow_lod);
        let options = glsl::Options {
            version,
            writer_flags: flags,
            ..Default::default()
        };
        for ep in &module.entry_points {
            let pipeline = glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut code = String::new();
            glsl::Writer::new(
                &mut code,
                &module,
                &info,
                &options,
                &pipeline,
                Default::default(),
            )
            .and_then(|mut w| w.write())
            .unwrap_or_else(|e| panic!("{name}/{} on GLSL {version:?}: {e}", ep.name));
            assert!(code.starts_with("#version"), "{name}/{}", ep.name);
            written += 1;
        }
    }
    written
}

fn variant_name(src: &str) -> &'static str {
    forward_variants()
        .iter()
        .find(|(_, s)| *s == src)
        .map(|(n, _)| *n)
        .expect("selected source is a listed forward variant")
}

/// The forward module selected for a GL device, with or without storage
/// buffers, translates to every GLSL version such a device reports.
#[test]
fn gl_forward_variants_translate_to_glsl() {
    for clustered in [true, false] {
        let src = forward_source_for(wgpu::Backend::Gl, clustered);
        let name = variant_name(src);
        assert!(uses_focus_texels(wgpu::Backend::Gl, clustered), "{name}");
        for version in versions(clustered) {
            let n = translate(name, src, version);
            assert!(n >= 2 * 13, "{name}: only {n} entry points written");
        }
    }
}

/// The GL forward variants keep the contact-hardening blocker search over
/// the focus map's float view (group 0 binding 9), so GL soft shadows are
/// the same search as elsewhere rather than a fixed blocker distance.
#[test]
fn gl_forward_variants_search_the_focus_map_texels() {
    for clustered in [true, false] {
        let src = forward_source_for(wgpu::Backend::Gl, clustered);
        let name = variant_name(src);
        let (module, _) = validated(name, src);
        let texels = module
            .global_variables
            .iter()
            .find(|(_, g)| g.name.as_deref() == Some("shadow_focus_texels"))
            .unwrap_or_else(|| panic!("{name}: no focus map float view"))
            .1;
        let b = texels.binding.as_ref().expect("bound");
        assert_eq!((b.group, b.binding), (0, 9), "{name}");
        assert!(
            matches!(
                module.types[texels.ty].inner,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false
                    },
                }
            ),
            "{name}: binding 9 must be a non-depth 2D float texture"
        );
        assert!(
            src.contains("textureLoad(shadow_focus_texels"),
            "{name}: blocker search must load focus map texels"
        );
    }
}

/// Non-GL devices with storage buffers keep the module that loads depth
/// directly; every other backend/capability pair resolves to a listed
/// variant, and only GL-safe variants are ever selected for GL.
#[test]
fn selection_covers_every_backend() {
    let backends = [
        wgpu::Backend::Noop,
        wgpu::Backend::Vulkan,
        wgpu::Backend::Metal,
        wgpu::Backend::Dx12,
        wgpu::Backend::Gl,
        wgpu::Backend::BrowserWebGpu,
    ];
    let direct = forward_variants()
        .iter()
        .find(|(n, _)| *n == "pbr_forward")
        .expect("pbr_forward")
        .1;
    for backend in backends {
        for clustered in [true, false] {
            let src = forward_source_for(backend, clustered);
            let name = variant_name(src);
            let is_direct = backend != wgpu::Backend::Gl && clustered;
            assert_eq!(
                src == direct,
                is_direct,
                "{backend:?} clustered={clustered}: {name}"
            );
            assert_eq!(
                uses_focus_texels(backend, clustered),
                !is_direct,
                "{backend:?} clustered={clustered}"
            );
        }
    }
}

/// Every forward variant validates with naga (all three are listed).
#[test]
fn every_forward_variant_validates() {
    for (name, src) in forward_variants() {
        validated(name, src);
    }
    assert_eq!(forward_variants().len(), 3);
}

/// The other PBR modules (the BRDF library and the shadow pass) compile
/// on every GL device.
#[test]
fn other_pbr_modules_translate_to_glsl() {
    for (name, src) in shader_sources() {
        if name.starts_with("pbr_forward") {
            continue;
        }
        for storage in [true, false] {
            for version in versions(storage) {
                translate(name, src, version);
            }
        }
    }
}

/// The GLSL of entry point `entry` of `src` for `version`, with the writer
/// flags of wgpu's GL backend.
fn glsl_of(name: &str, src: &str, version: glsl::Version, entry: &str) -> String {
    let (module, info) = validated(name, src);
    let ep = module
        .entry_points
        .iter()
        .find(|ep| ep.name == entry)
        .unwrap_or_else(|| panic!("{name}: no entry point {entry}"));
    let options = glsl::Options {
        version,
        writer_flags: glsl::WriterFlags::ADJUST_COORDINATE_SPACE
            | glsl::WriterFlags::FORCE_POINT_SIZE,
        ..Default::default()
    };
    let pipeline = glsl::PipelineOptions {
        shader_stage: ep.stage,
        entry_point: ep.name.clone(),
        multiview: None,
    };
    let mut code = String::new();
    glsl::Writer::new(
        &mut code,
        &module,
        &info,
        &options,
        &pipeline,
        Default::default(),
    )
    .and_then(|mut w| w.write())
    .unwrap_or_else(|e| panic!("{name}/{entry} on GLSL {version:?}: {e}"));
    code
}

/// The downlevel flags of a GL device without sample variables (WebGL2,
/// GLES 3.0 without `OES_sample_variables`, desktop GL 3.3).
fn no_sample_variables() -> wgpu::DownlevelFlags {
    wgpu::DownlevelFlags::all() - wgpu::DownlevelFlags::MULTISAMPLED_SHADING
}

/// GLSL ES 3.00 has no `gl_SampleMask` (Chrome's ANGLE rejected a High
/// preset pipeline with "undeclared identifier"): every entry point the
/// renderer can give a GL device without sample variables, at every preset
/// and for every pipeline family, translates for GLSL ES 3.00 (WebGL2 and
/// GLES) without referencing it. So do the other PBR modules' entry
/// points. Before, the sample-mask writers were built for any 4x MSAA
/// target, WebGL2 included.
#[test]
fn webgl2_entry_points_never_write_the_sample_mask() {
    let src = forward_source_for(wgpu::Backend::Gl, false);
    let name = variant_name(src);
    for flags in [no_sample_variables(), wgpu::DownlevelFlags::empty()] {
        assert!(!writes_sample_masks(wgpu::Backend::Gl, flags));
        let entries = forward_entry_points(wgpu::Backend::Gl, flags);
        assert!(entries.len() >= 13, "{entries:?}");
        for is_webgl in [true, false] {
            let version = glsl::Version::Embedded {
                version: 300,
                is_webgl,
            };
            for entry in &entries {
                let code = glsl_of(name, src, version, entry);
                assert!(
                    !code.contains("gl_SampleMask"),
                    "{name}/{entry} on GLSL {version:?} writes gl_SampleMask"
                );
            }
        }
    }
    for (other, src) in shader_sources() {
        if other.starts_with("pbr_forward") {
            continue;
        }
        let (module, _) = validated(other, src);
        for ep in &module.entry_points {
            let version = glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            };
            let code = glsl_of(other, src, version, &ep.name);
            assert!(!code.contains("gl_SampleMask"), "{other}/{}", ep.name);
        }
    }
}

/// The renderer's list of forward entry points is complete: every entry
/// point of the module is listed for a device that writes sample masks,
/// and exactly the sample-mask writers are left out for one that cannot.
/// Where sample variables exist (GLES 3.2, desktop GL 4.x) the writers
/// translate and do write `gl_SampleMask`.
#[test]
fn forward_entry_points_cover_the_module() {
    for clustered in [true, false] {
        let src = forward_source_for(wgpu::Backend::Gl, clustered);
        let name = variant_name(src);
        let (module, _) = validated(name, src);
        let all: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        let full = forward_entry_points(wgpu::Backend::Gl, wgpu::DownlevelFlags::all());
        let mut sorted_all = all.clone();
        sorted_all.sort_unstable();
        let mut sorted_full = full.clone();
        sorted_full.sort_unstable();
        assert_eq!(sorted_full, sorted_all, "{name}");
        let limited = forward_entry_points(wgpu::Backend::Gl, no_sample_variables());
        let writers: Vec<&str> = full
            .iter()
            .copied()
            .filter(|e| !limited.contains(e))
            .collect();
        assert_eq!(
            writers,
            ["fs_opaque_masked", "fs_opaque_tex_masked"],
            "{name}"
        );
        if clustered {
            for version in [
                glsl::Version::Embedded {
                    version: 320,
                    is_webgl: false,
                },
                glsl::Version::Desktop(430),
            ] {
                for entry in &writers {
                    let code = glsl_of(name, src, version, entry);
                    assert!(code.contains("gl_SampleMask"), "{name}/{entry} {version:?}");
                }
            }
        }
    }
}

/// No other WGSL in this crate writes a sample mask: only the forward
/// module's two masked entry points do, so the capability check above
/// covers every pipeline a GL device can be given.
#[test]
fn only_the_forward_module_writes_sample_masks() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|e| e.expect("dir entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "wgsl" || x == "rs") {
                out.push(p);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let mut writers = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        let n = text.matches("@builtin(sample_mask)").count();
        if n > 0 {
            let rel = f.strip_prefix(&root).expect("under src");
            writers.push((rel.to_string_lossy().replace('\\', "/"), n));
        }
    }
    assert_eq!(writers, [("pbr/shaders/forward.wgsl".to_string(), 1)]);
}
