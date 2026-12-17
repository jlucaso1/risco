use super::{
    device::{Result, create},
    ffi as vk,
};
#[cfg(feature = "textures")]
use crate::TexturedVertex;
use crate::{
    Camera, Vertex,
    platform::{FAR, HALF_HEIGHT, NEAR, half_width},
};
use std::ptr::null;

pub(super) type Matrix = [[f32; 4]; 4];

pub(super) fn screen([w, h]: [i32; 2]) -> Matrix {
    [
        [2. / w as f32, 0., 0., 0.],
        [0., 2. / h as f32, 0., 0.],
        [0., 0., -0.5, 0.],
        [-1., -1., 0.5, 1.],
    ]
}

/// The flat screen matrix with every fragment at the far plane,
/// ignoring vertex Z. X and Y match `screen` exactly, so coverage
/// and interpolation match a flat draw pixel for pixel; only the
/// depth differs. The depth sits one D16 step below the clear
/// value: it passes where nothing wrote depth and fails behind
/// any world fragment closer than the far plane.
pub(super) fn backdrop([w, h]: [i32; 2]) -> Matrix {
    [
        [2. / w as f32, 0., 0., 0.],
        [0., 2. / h as f32, 0., 0.],
        [0., 0., 0., 0.],
        [-1., -1., 65_534. / 65_535., 1.],
    ]
}

#[cfg(feature = "mesh3d")]
#[inline]
pub(super) fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|col| {
        std::array::from_fn(|row| (0..4).map(|k| a[k][row] * b[col][k]).sum())
    })
}

pub(super) fn perspective([w, h]: [i32; 2], camera: Camera) -> Matrix {
    let (s, c) = camera.pitch_degrees.to_radians().sin_cos();
    let d = camera.distance;
    // Near 1 and far 64. Vulkan flips Y and clips Z to [0,w].
    let z = (FAR / (FAR - NEAR)) as f32;
    let y = (NEAR / HALF_HEIGHT) as f32;
    [
        [(NEAR / half_width(w, h)) as f32, 0., 0., 0.],
        [0., -y * c, -s * z, -s],
        [0., y * s, -c * z, -c],
        [0., 0., (d - NEAR as f32) * z, d],
    ]
}

/// Projection times an explicit view transform. Under `mesh3d` this
/// equals `perspective` for `camera.view()`, which the tests pin.
#[cfg(feature = "mesh3d")]
pub(super) fn projected(size: [i32; 2], view: &crate::Transform3D) -> Matrix {
    let z = (FAR / (FAR - NEAR)) as f32;
    let y = (NEAR / HALF_HEIGHT) as f32;
    let projection: Matrix = [
        [(NEAR / half_width(size[0], size[1])) as f32, 0., 0., 0.],
        [0., -y, 0., 0.],
        [0., 0., -z, -1.],
        [0., 0., -(NEAR as f32) * z, 0.],
    ];
    multiply(&projection, &view.columns())
}

/// Depth and blend state for one pipeline variant. The `Opaque*`
/// variants keep their base variant's depth test and write but
/// disable blending, for draws whose fragments all have alpha one:
/// source-over with a source alpha of one writes the source color
/// and alpha unchanged, so skipping the blend is pixel-identical
/// and avoids the framebuffer read-modify-write. `Backdrop` tests
/// depth at the far plane without writing it, so a background
/// placed after opaque world layers only shades the pixels they
/// left uncovered.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Flat,
    Backdrop,
    World,
    OpaqueFlat,
    OpaqueBackdrop,
    OpaqueWorld,
}

impl State {
    fn depth_test(self) -> bool {
        !matches!(self, State::Flat | State::OpaqueFlat)
    }

    fn depth_write(self) -> bool {
        matches!(self, State::World | State::OpaqueWorld)
    }

    fn blend(self) -> bool {
        !matches!(
            self,
            State::OpaqueFlat | State::OpaqueBackdrop | State::OpaqueWorld
        )
    }
}

/// Which attachments the render pass clears when a frame begins.
/// Variants differ only in load operations, so one set of pipelines
/// stays compatible with every plan.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ClearPlan {
    pub color: bool,
    pub depth: bool,
}

impl ClearPlan {
    fn slot(self) -> Option<usize> {
        match (self.color, self.depth) {
            (true, true) => None,
            (true, false) => Some(0),
            (false, true) => Some(1),
            (false, false) => Some(2),
        }
    }
}

#[derive(Default)]
pub(super) struct Pipelines {
    device: vk::Device,
    pub format: u32,
    pub pass: vk::RenderPass,
    // Lazily built compatible variants of `pass`, one per plan that
    // skips a clear, so scenes that always clear both attachments
    // never pay for them.
    pass_variants: [vk::RenderPass; 3],
    pub layout: vk::PipelineLayout,
    pub flat: vk::Pipeline,
    // Built on first use, like the opaque variants, so scenes
    // without a backdrop layer never pay for it.
    pub backdrop: vk::Pipeline,
    pub world: vk::Pipeline,
    // Built on first use, like the instanced pipelines, so scenes
    // without an opaque draw in that space never pay for the variant.
    pub flat_opaque: vk::Pipeline,
    pub backdrop_opaque: vk::Pipeline,
    pub world_opaque: vk::Pipeline,
    #[cfg(feature = "mesh3d")]
    pub instanced: vk::Pipeline,
    #[cfg(feature = "mesh3d")]
    pub instanced_opaque: vk::Pipeline,
    #[cfg(feature = "textures")]
    pub tex_layout: vk::PipelineLayout,
    #[cfg(feature = "textures")]
    pub tex_flat: vk::Pipeline,
    #[cfg(feature = "textures")]
    pub tex_world: vk::Pipeline,
}

impl Pipelines {
    pub fn new(
        device: vk::Device,
        format: u32,
        #[cfg(feature = "textures")] set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self> {
        let mut pipelines = Self {
            device,
            format,
            ..Default::default()
        };
        pipelines.pass = render_pass(
            device,
            format,
            ClearPlan {
                color: true,
                depth: true,
            },
        )?;
        let range = vk::PushConstantRange {
            stage_flags: vk::SHADER_STAGE_VERTEX_BIT,
            size: size_of::<Matrix>() as u32,
            ..Default::default()
        };
        let info = vk::PipelineLayoutCreateInfo {
            push_constant_range_count: 1,
            p_push_constant_ranges: &range,
            ..Default::default()
        };
        pipelines.layout =
            create(|out| unsafe { vk::create_pipeline_layout(device, &info, null(), out) })?;
        pipelines.flat = pipelines.scene_pipeline(State::Flat)?;
        pipelines.world = pipelines.scene_pipeline(State::World)?;
        #[cfg(feature = "textures")]
        {
            // The descriptor set layout lives in the texture store, not
            // here. Pipelines drop on resize while texture sets stay alive,
            // so this layout only borrows the set layout.
            let info = vk::PipelineLayoutCreateInfo {
                set_layout_count: 1,
                p_set_layouts: &set_layout,
                push_constant_range_count: 1,
                p_push_constant_ranges: &range,
                ..Default::default()
            };
            pipelines.tex_layout =
                create(|out| unsafe { vk::create_pipeline_layout(device, &info, null(), out) })?;
            let vertex = Shader::new(device, include_bytes!("texture.vert.spv"))?;
            let fragment = Shader::new(device, include_bytes!("texture.frag.spv"))?;
            let stages = [
                vertex.stage(vk::SHADER_STAGE_VERTEX_BIT),
                fragment.stage(vk::SHADER_STAGE_FRAGMENT_BIT),
            ];
            let attributes = [
                vk::VertexInputAttributeDescription {
                    format: vk::FORMAT_R32G32B32_SFLOAT,
                    ..Default::default()
                },
                vk::VertexInputAttributeDescription {
                    location: 1,
                    offset: std::mem::offset_of!(TexturedVertex, color) as u32,
                    format: vk::FORMAT_R8G8B8A8_UNORM,
                    ..Default::default()
                },
                vk::VertexInputAttributeDescription {
                    location: 2,
                    offset: std::mem::offset_of!(TexturedVertex, uv) as u32,
                    format: vk::FORMAT_R32G32_SFLOAT,
                    ..Default::default()
                },
            ];
            let binding = [vk::VertexInputBindingDescription {
                stride: size_of::<TexturedVertex>() as u32,
                ..Default::default()
            }];
            // Textured draws always blend: the texel alpha is not
            // known here, so a textured draw is never proven opaque.
            pipelines.tex_flat = pipelines.build(
                &stages,
                State::Flat,
                pipelines.tex_layout,
                &binding,
                &attributes,
            )?;
            pipelines.tex_world = pipelines.build(
                &stages,
                State::World,
                pipelines.tex_layout,
                &binding,
                &attributes,
            )?;
        }
        Ok(pipelines)
    }

    pub(super) fn ensure_backdrop(&mut self) -> Result<vk::Pipeline> {
        if self.backdrop.0.is_null() {
            self.backdrop = self.scene_pipeline(State::Backdrop)?;
        }
        Ok(self.backdrop)
    }

    pub(super) fn ensure_flat_opaque(&mut self) -> Result<vk::Pipeline> {
        if self.flat_opaque.0.is_null() {
            self.flat_opaque = self.scene_pipeline(State::OpaqueFlat)?;
        }
        Ok(self.flat_opaque)
    }

    pub(super) fn ensure_backdrop_opaque(&mut self) -> Result<vk::Pipeline> {
        if self.backdrop_opaque.0.is_null() {
            self.backdrop_opaque = self.scene_pipeline(State::OpaqueBackdrop)?;
        }
        Ok(self.backdrop_opaque)
    }

    pub(super) fn ensure_pass(&mut self, plan: ClearPlan) -> Result<vk::RenderPass> {
        let Some(slot) = plan.slot() else {
            return Ok(self.pass);
        };
        if self.pass_variants[slot].0.is_null() {
            self.pass_variants[slot] = render_pass(self.device, self.format, plan)?;
        }
        Ok(self.pass_variants[slot])
    }

    pub(super) fn pass_for(&self, plan: ClearPlan) -> vk::RenderPass {
        match plan.slot() {
            None => self.pass,
            Some(slot) => self.pass_variants[slot],
        }
    }

    pub(super) fn ensure_world_opaque(&mut self) -> Result<vk::Pipeline> {
        if self.world_opaque.0.is_null() {
            self.world_opaque = self.scene_pipeline(State::OpaqueWorld)?;
        }
        Ok(self.world_opaque)
    }

    fn scene_pipeline(&self, state: State) -> Result<vk::Pipeline> {
        let vertex = Shader::new(self.device, include_bytes!("scene.vert.spv"))?;
        let fragment = Shader::new(self.device, include_bytes!("scene.frag.spv"))?;
        let stages = [
            vertex.stage(vk::SHADER_STAGE_VERTEX_BIT),
            fragment.stage(vk::SHADER_STAGE_FRAGMENT_BIT),
        ];
        let attributes = [
            vk::VertexInputAttributeDescription {
                format: vk::FORMAT_R32G32B32_SFLOAT,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 1,
                offset: std::mem::offset_of!(Vertex, color) as u32,
                format: vk::FORMAT_R8G8B8A8_UNORM,
                ..Default::default()
            },
        ];
        let binding = [vk::VertexInputBindingDescription {
            stride: size_of::<Vertex>() as u32,
            ..Default::default()
        }];
        self.build(&stages, state, self.layout, &binding, &attributes)
    }

    #[cfg(feature = "mesh3d")]
    pub(super) fn ensure_instanced(&mut self, opaque: bool) -> Result<vk::Pipeline> {
        let slot = if opaque {
            &mut self.instanced_opaque
        } else {
            &mut self.instanced
        };
        if !slot.0.is_null() {
            return Ok(*slot);
        }
        let vertex = Shader::new(self.device, include_bytes!("scene_instanced.vert.spv"))?;
        let fragment = Shader::new(self.device, include_bytes!("scene.frag.spv"))?;
        let stages = [
            vertex.stage(vk::SHADER_STAGE_VERTEX_BIT),
            fragment.stage(vk::SHADER_STAGE_FRAGMENT_BIT),
        ];
        let bindings = [
            vk::VertexInputBindingDescription {
                stride: size_of::<Vertex>() as u32,
                ..Default::default()
            },
            vk::VertexInputBindingDescription {
                binding: 1,
                stride: size_of::<Matrix>() as u32,
                input_rate: vk::VERTEX_INPUT_RATE_INSTANCE,
            },
        ];
        let mut attributes = [vk::VertexInputAttributeDescription {
            format: vk::FORMAT_R32G32B32_SFLOAT,
            ..Default::default()
        }; 6];
        attributes[1] = vk::VertexInputAttributeDescription {
            location: 1,
            offset: std::mem::offset_of!(Vertex, color) as u32,
            format: vk::FORMAT_R8G8B8A8_UNORM,
            ..Default::default()
        };
        for (i, attribute) in attributes[2..].iter_mut().enumerate() {
            *attribute = vk::VertexInputAttributeDescription {
                location: 2 + i as u32,
                binding: 1,
                format: vk::FORMAT_R32G32B32A32_SFLOAT,
                offset: (i * 16) as u32,
            };
        }
        let state = if opaque {
            State::OpaqueWorld
        } else {
            State::World
        };
        let pipeline = self.build(&stages, state, self.layout, &bindings, &attributes)?;
        if opaque {
            self.instanced_opaque = pipeline;
        } else {
            self.instanced = pipeline;
        }
        Ok(pipeline)
    }

    fn build(
        &self,
        stages: &[vk::PipelineShaderStageCreateInfo; 2],
        state: State,
        layout: vk::PipelineLayout,
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
    ) -> Result<vk::Pipeline> {
        let input = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: bindings.len() as u32,
            p_vertex_binding_descriptions: bindings.as_ptr(),
            vertex_attribute_description_count: attributes.len() as u32,
            p_vertex_attribute_descriptions: attributes.as_ptr(),
            ..Default::default()
        };
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
            ..Default::default()
        };
        let view = vk::PipelineViewportStateCreateInfo {
            viewport_count: 1,
            scissor_count: 1,
            ..Default::default()
        };
        let dynamic_states = [vk::DYNAMIC_STATE_VIEWPORT, vk::DYNAMIC_STATE_SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo {
            dynamic_state_count: dynamic_states.len() as u32,
            p_dynamic_states: dynamic_states.as_ptr(),
            ..Default::default()
        };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            line_width: 1.,
            ..Default::default()
        };
        let samples = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SAMPLE_COUNT_1_BIT,
            ..Default::default()
        };
        let depth = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: state.depth_test() as u32,
            depth_write_enable: state.depth_write() as u32,
            depth_compare_op: vk::COMPARE_OP_LESS,
            ..Default::default()
        };
        // Source-over into premultiplied storage. The opaque world
        // variant disables blending; every fragment it draws has
        // alpha one, where source-over is the identity.
        let blend = vk::PipelineColorBlendAttachmentState {
            blend_enable: state.blend() as u32,
            src_color_blend_factor: vk::BLEND_FACTOR_SRC_ALPHA,
            dst_color_blend_factor: vk::BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            src_alpha_blend_factor: vk::BLEND_FACTOR_ONE,
            dst_alpha_blend_factor: vk::BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            color_write_mask: 0xf,
            ..Default::default()
        };
        let color = vk::PipelineColorBlendStateCreateInfo {
            attachment_count: 1,
            p_attachments: &blend,
            ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            stage_count: 2,
            p_stages: stages.as_ptr(),
            p_vertex_input_state: &input,
            p_input_assembly_state: &assembly,
            p_viewport_state: &view,
            p_rasterization_state: &raster,
            p_multisample_state: &samples,
            p_depth_stencil_state: &depth,
            p_color_blend_state: &color,
            p_dynamic_state: &dynamic,
            layout,
            render_pass: self.pass,
            ..Default::default()
        };
        create(|out| unsafe {
            vk::create_graphics_pipelines(self.device, Default::default(), 1, &info, null(), out)
        })
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            #[cfg(feature = "mesh3d")]
            {
                if !self.instanced.0.is_null() {
                    vk::destroy_pipeline(self.device, self.instanced, null());
                }
                if !self.instanced_opaque.0.is_null() {
                    vk::destroy_pipeline(self.device, self.instanced_opaque, null());
                }
            }
            if !self.world_opaque.0.is_null() {
                vk::destroy_pipeline(self.device, self.world_opaque, null());
            }
            if !self.backdrop_opaque.0.is_null() {
                vk::destroy_pipeline(self.device, self.backdrop_opaque, null());
            }
            if !self.flat_opaque.0.is_null() {
                vk::destroy_pipeline(self.device, self.flat_opaque, null());
            }
            if !self.backdrop.0.is_null() {
                vk::destroy_pipeline(self.device, self.backdrop, null());
            }
            vk::destroy_pipeline(self.device, self.world, null());
            vk::destroy_pipeline(self.device, self.flat, null());
            #[cfg(feature = "textures")]
            {
                vk::destroy_pipeline(self.device, self.tex_world, null());
                vk::destroy_pipeline(self.device, self.tex_flat, null());
                vk::destroy_pipeline_layout(self.device, self.tex_layout, null());
            }
            vk::destroy_pipeline_layout(self.device, self.layout, null());
            for variant in self.pass_variants {
                if !variant.0.is_null() {
                    vk::destroy_render_pass(self.device, variant, null());
                }
            }
            vk::destroy_render_pass(self.device, self.pass, null());
        }
    }
}

struct Shader(vk::Device, vk::ShaderModule);
impl Shader {
    fn new<const N: usize>(device: vk::Device, bytes: &[u8; N]) -> Result<Self> {
        const {
            assert!(N.is_multiple_of(4));
        }
        #[repr(align(4))]
        struct Words<const M: usize>([u8; M]);
        let code = Words(*bytes);
        let info = vk::ShaderModuleCreateInfo {
            code_size: N,
            p_code: code.0.as_ptr().cast(),
            ..Default::default()
        };
        let module = create(|out| unsafe { vk::create_shader_module(device, &info, null(), out) })?;
        Ok(Self(device, module))
    }
    fn stage(&self, stage: u32) -> vk::PipelineShaderStageCreateInfo {
        vk::PipelineShaderStageCreateInfo {
            stage,
            module: self.1,
            p_name: c"main".as_ptr(),
            ..Default::default()
        }
    }
}
impl Drop for Shader {
    fn drop(&mut self) {
        unsafe {
            vk::destroy_shader_module(self.0, self.1, null());
        }
    }
}

fn render_pass(device: vk::Device, format: u32, plan: ClearPlan) -> Result<vk::RenderPass> {
    let load_op = |clear: bool| {
        if clear {
            vk::ATTACHMENT_LOAD_OP_CLEAR
        } else {
            vk::ATTACHMENT_LOAD_OP_DONT_CARE
        }
    };
    let color = vk::AttachmentDescription {
        format,
        samples: vk::SAMPLE_COUNT_1_BIT,
        load_op: load_op(plan.color),
        store_op: vk::ATTACHMENT_STORE_OP_STORE,
        stencil_load_op: vk::ATTACHMENT_LOAD_OP_DONT_CARE,
        stencil_store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        initial_layout: vk::IMAGE_LAYOUT_UNDEFINED,
        final_layout: vk::IMAGE_LAYOUT_PRESENT_SRC,
        ..Default::default()
    };
    let depth = vk::AttachmentDescription {
        format: vk::FORMAT_D16_UNORM,
        load_op: load_op(plan.depth),
        store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        stencil_load_op: vk::ATTACHMENT_LOAD_OP_DONT_CARE,
        stencil_store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        final_layout: vk::IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        ..color
    };
    let attachments = [color, depth];
    let color_ref = vk::AttachmentReference {
        attachment: 0,
        layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    };
    let depth_ref = vk::AttachmentReference {
        attachment: 1,
        layout: vk::IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    };
    let subpass = vk::SubpassDescription {
        pipeline_bind_point: vk::PIPELINE_BIND_POINT_GRAPHICS,
        color_attachment_count: 1,
        p_color_attachments: &color_ref,
        p_depth_stencil_attachment: &depth_ref,
        ..Default::default()
    };
    // All images share one transient depth attachment on the same graphics queue.
    let tests =
        vk::PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | vk::PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
    let dependency = vk::SubpassDependency {
        src_subpass: u32::MAX,
        dst_subpass: 0,
        src_stage_mask: tests | vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        dst_stage_mask: tests | vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        src_access_mask: vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
        dst_access_mask: vk::ACCESS_COLOR_ATTACHMENT_WRITE_BIT
            | vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT
            | vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT,
        ..Default::default()
    };
    let info = vk::RenderPassCreateInfo {
        attachment_count: 2,
        p_attachments: attachments.as_ptr(),
        subpass_count: 1,
        p_subpasses: &subpass,
        dependency_count: 1,
        p_dependencies: &dependency,
        ..Default::default()
    };
    create(|out| unsafe { vk::create_render_pass(device, &info, null(), out) })
}
