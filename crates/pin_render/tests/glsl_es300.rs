//! REQ-WEB-013 / REQ-WEB-015 / REQ-WEB-016: the GL artifact must have
//! a graphics-only path without storage bindings on GLSL ES 3.00.
use naga::back::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};

#[test]
fn req_web_013_all_webgl_stages_translate_to_es300() {
    let options = glsl::Options {
        version: glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        ..Default::default()
    };
    let mut count = 0;
    for (name, source) in pin_render::gpu::app_shaders(true) {
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        for (_, v) in module.global_variables.iter() {
            assert!(
                !matches!(v.space, naga::AddressSpace::Storage { .. }),
                "{name}: storage buffer"
            );
            assert!(
                !matches!(
                    module.types[v.ty].inner,
                    naga::TypeInner::Image {
                        class: naga::ImageClass::Storage { .. },
                        ..
                    }
                ),
                "{name}: storage texture"
            );
        }
        for ep in &module.entry_points {
            assert!(
                matches!(
                    ep.stage,
                    naga::ShaderStage::Fragment | naga::ShaderStage::Vertex
                ),
                "{name}: {}",
                ep.name
            );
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
            .unwrap_or_else(|e| panic!("{name}/{}: {e}", ep.name));
            assert!(code.starts_with("#version 300 es"));
            count += 1;
        }
    }
    assert!(count >= 20, "missing application shaders ({count} entries)");
}
