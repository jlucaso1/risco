use super::{
    device::{Result, create, destroy_if_present},
    ffi as vk,
};
#[cfg(feature = "textures")]
use crate::TexturedVertex;
use crate::{Camera, Vertex};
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
pub(super) fn backdrop(size: [i32; 2]) -> Matrix {
    let mut matrix = screen(size);
    matrix[2] = [0., 0., 0., 0.];
    matrix[3][2] = crate::BACKDROP_DEPTH;
    matrix
}

pub(super) fn perspective([w, h]: [i32; 2], camera: Camera) -> Matrix {
    crate::perspective_matrix(w as u32, h as u32, camera)
}

/// Projection times an explicit view transform. Under `mesh3d` this
/// equals `perspective` for `camera.view()`, which the tests pin.
#[cfg(feature = "mesh3d")]
pub(super) fn projected(size: [i32; 2], view: &crate::Transform3D) -> Matrix {
    crate::projected_matrix(size[0] as u32, size[1] as u32, view)
}

/// Depth and blend state for one pipeline variant. The `Opaque*`
/// variants keep their base variant's depth test and write but
/// disable blending, for draws whose fragments all have alpha one:
/// source-over with a source alpha of one writes the source color
/// and alpha unchanged, so skipping the blend is pixel-identical
/// and avoids the framebuffer read-modify-write. `Backdrop` tests
/// depth at the far plane without writing it, so a background
/// placed after opaque world layers only shades the pixels they
/// left uncovered. The `Blend*` variants keep their
/// base variant's depth state and blend with one advanced
/// operation instead of source-over, so an opaque blended batch
/// never takes the blend-disabled variant.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Flat,
    Backdrop,
    World,
    OpaqueFlat,
    OpaqueBackdrop,
    OpaqueWorld,
    #[cfg(feature = "blend-gpu")]
    BlendFlat(crate::BlendMode),
    #[cfg(feature = "blend-gpu")]
    BlendBackdrop(crate::BlendMode),
    #[cfg(feature = "blend-gpu")]
    BlendWorld(crate::BlendMode),
}

impl State {
    fn depth_test(self) -> bool {
        match self {
            State::Flat | State::OpaqueFlat => false,
            #[cfg(feature = "blend-gpu")]
            State::BlendFlat(_) => false,
            _ => true,
        }
    }

    fn depth_write(self) -> bool {
        match self {
            State::World | State::OpaqueWorld => true,
            #[cfg(feature = "blend-gpu")]
            State::BlendWorld(_) => true,
            _ => false,
        }
    }

    /// The `VK_EXT_blend_operation_advanced` operation for a
    /// blended variant, `None` for every source-over variant.
    /// Values are the `VkBlendOp` enumerants from vulkan_core.h;
    /// the separable modes run from multiply to exclusion in
    /// `BlendMode::ALL` order.
    #[cfg(feature = "blend-gpu")]
    fn advanced_op(self) -> Option<u32> {
        let mode = match self {
            State::BlendFlat(mode) | State::BlendBackdrop(mode) | State::BlendWorld(mode) => mode,
            _ => return None,
        };
        Some(match mode {
            crate::BlendMode::SourceOver => return None,
            crate::BlendMode::Multiply => 1_000_148_012,
            crate::BlendMode::Screen => 1_000_148_013,
            crate::BlendMode::Overlay => 1_000_148_014,
            crate::BlendMode::Darken => 1_000_148_015,
            crate::BlendMode::Lighten => 1_000_148_016,
            crate::BlendMode::ColorDodge => 1_000_148_017,
            crate::BlendMode::ColorBurn => 1_000_148_018,
            crate::BlendMode::HardLight => 1_000_148_019,
            crate::BlendMode::SoftLight => 1_000_148_020,
            crate::BlendMode::Difference => 1_000_148_021,
            crate::BlendMode::Exclusion => 1_000_148_022,
        })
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
pub(super) enum ClearPlan {
    ColorAndDepth,
    ColorOnly,
    DepthOnly,
    Neither,
}

enum PassSlot {
    Main,
    Variant(usize),
}

impl ClearPlan {
    pub(super) fn new(clear_color: bool, clear_depth: bool) -> Self {
        match (clear_color, clear_depth) {
            (true, true) => Self::ColorAndDepth,
            (true, false) => Self::ColorOnly,
            (false, true) => Self::DepthOnly,
            (false, false) => Self::Neither,
        }
    }

    fn clears_color(self) -> bool {
        matches!(self, Self::ColorAndDepth | Self::ColorOnly)
    }

    fn clears_depth(self) -> bool {
        matches!(self, Self::ColorAndDepth | Self::DepthOnly)
    }

    fn slot(self) -> PassSlot {
        match self {
            Self::ColorAndDepth => PassSlot::Main,
            Self::ColorOnly => PassSlot::Variant(0),
            Self::DepthOnly => PassSlot::Variant(1),
            Self::Neither => PassSlot::Variant(2),
        }
    }
}

fn attribute(
    location: u32,
    binding: u32,
    format: u32,
    offset: u32,
) -> vk::VertexInputAttributeDescription {
    vk::VertexInputAttributeDescription {
        location,
        binding,
        format,
        offset,
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Attachments {
    #[default]
    ColorDepth,
    #[cfg(feature = "vulkan-host")]
    Color,
}

impl Attachments {
    pub(super) fn depth(self) -> bool {
        self == Self::ColorDepth
    }

    pub(super) fn count(self) -> u32 {
        1 + u32::from(self.depth())
    }

    fn slot(self, plan: ClearPlan) -> PassSlot {
        if !self.depth() && plan == ClearPlan::ColorOnly {
            PassSlot::Main
        } else {
            plan.slot()
        }
    }
}

#[derive(Default)]
pub(super) struct Pipelines {
    pub attachments: Attachments,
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
    // Advanced blend variants by space (flat, backdrop, world)
    // and non-source-over mode, built on first use like the
    // opaque variants. A scene that never blends a batch in a
    // space and mode never pays for that pipeline.
    #[cfg(feature = "blend-gpu")]
    blended: [[vk::Pipeline; 11]; 3],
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

/// Slot of a non-source-over mode in the blended pipeline
/// table, in `BlendMode::ALL` order past source-over.
#[cfg(feature = "blend-gpu")]
fn blend_index(mode: crate::BlendMode) -> Option<usize> {
    Some(match mode {
        crate::BlendMode::SourceOver => return None,
        crate::BlendMode::Multiply => 0,
        crate::BlendMode::Screen => 1,
        crate::BlendMode::Overlay => 2,
        crate::BlendMode::Darken => 3,
        crate::BlendMode::Lighten => 4,
        crate::BlendMode::ColorDodge => 5,
        crate::BlendMode::ColorBurn => 6,
        crate::BlendMode::HardLight => 7,
        crate::BlendMode::SoftLight => 8,
        crate::BlendMode::Difference => 9,
        crate::BlendMode::Exclusion => 10,
    })
}

macro_rules! ensure_pipeline {
    ($name:ident, $field:ident, $state:expr) => {
        pub(super) fn $name(&mut self) -> Result<vk::Pipeline> {
            if self.$field.0.is_null() {
                self.$field = self.scene_pipeline($state)?;
            }
            Ok(self.$field)
        }
    };
}

impl Pipelines {
    pub(super) fn empty(attachments: Attachments) -> Self {
        Self {
            attachments,
            ..Self::default()
        }
    }

    pub fn new(
        device: vk::Device,
        attachments: Attachments,
        format: u32,
        #[cfg(feature = "textures")] set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self> {
        let mut pipelines = Self {
            attachments,
            device,
            format,
            ..Default::default()
        };
        pipelines.pass = render_pass(
            device,
            format,
            attachments,
            ClearPlan::new(true, attachments.depth()),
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
        if attachments.depth() {
            pipelines.world = pipelines.scene_pipeline(State::World)?;
        }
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
                attribute(0, 0, vk::FORMAT_R32G32B32_SFLOAT, 0),
                attribute(
                    1,
                    0,
                    vk::FORMAT_R8G8B8A8_UNORM,
                    std::mem::offset_of!(TexturedVertex, color) as u32,
                ),
                attribute(
                    2,
                    0,
                    vk::FORMAT_R32G32_SFLOAT,
                    std::mem::offset_of!(TexturedVertex, uv) as u32,
                ),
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
            if attachments.depth() {
                pipelines.tex_world = pipelines.build(
                    &stages,
                    State::World,
                    pipelines.tex_layout,
                    &binding,
                    &attributes,
                )?;
            }
        }
        Ok(pipelines)
    }

    ensure_pipeline!(ensure_backdrop, backdrop, State::Backdrop);
    ensure_pipeline!(ensure_flat_opaque, flat_opaque, State::OpaqueFlat);
    ensure_pipeline!(
        ensure_backdrop_opaque,
        backdrop_opaque,
        State::OpaqueBackdrop
    );

    pub(super) fn ensure_pass(&mut self, plan: ClearPlan) -> Result<vk::RenderPass> {
        let PassSlot::Variant(slot) = self.attachments.slot(plan) else {
            return Ok(self.pass);
        };
        if self.pass_variants[slot].0.is_null() {
            self.pass_variants[slot] =
                render_pass(self.device, self.format, self.attachments, plan)?;
        }
        Ok(self.pass_variants[slot])
    }

    pub(super) fn pass_for(&self, plan: ClearPlan) -> vk::RenderPass {
        match self.attachments.slot(plan) {
            PassSlot::Main => self.pass,
            PassSlot::Variant(slot) => self.pass_variants[slot],
        }
    }

    ensure_pipeline!(ensure_world_opaque, world_opaque, State::OpaqueWorld);

    #[cfg(feature = "blend-gpu")]
    pub(super) fn ensure_flat_blend(&mut self, mode: crate::BlendMode) -> Result<()> {
        self.ensure_blend(0, State::BlendFlat(mode), mode)
    }

    #[cfg(feature = "blend-gpu")]
    pub(super) fn ensure_backdrop_blend(&mut self, mode: crate::BlendMode) -> Result<()> {
        self.ensure_blend(1, State::BlendBackdrop(mode), mode)
    }

    #[cfg(feature = "blend-gpu")]
    pub(super) fn ensure_world_blend(&mut self, mode: crate::BlendMode) -> Result<()> {
        self.ensure_blend(2, State::BlendWorld(mode), mode)
    }

    #[cfg(feature = "blend-gpu")]
    fn ensure_blend(&mut self, space: usize, state: State, mode: crate::BlendMode) -> Result<()> {
        let Some(index) = blend_index(mode) else {
            return Ok(());
        };
        if self.blended[space][index].0.is_null() {
            self.blended[space][index] = self.scene_pipeline(state)?;
        }
        Ok(())
    }

    /// The blended variant `ensure_*_blend` built for this space
    /// and mode. Recording only asks for a non-source-over mode
    /// it ensured first, so the slot is never null there.
    #[cfg(feature = "blend-gpu")]
    pub(super) fn flat_blend(&self, mode: crate::BlendMode) -> vk::Pipeline {
        self.blend_pipeline(0, mode)
    }

    #[cfg(feature = "blend-gpu")]
    pub(super) fn backdrop_blend(&self, mode: crate::BlendMode) -> vk::Pipeline {
        self.blend_pipeline(1, mode)
    }

    #[cfg(feature = "blend-gpu")]
    pub(super) fn world_blend(&self, mode: crate::BlendMode) -> vk::Pipeline {
        self.blend_pipeline(2, mode)
    }

    #[cfg(feature = "blend-gpu")]
    fn blend_pipeline(&self, space: usize, mode: crate::BlendMode) -> vk::Pipeline {
        blend_index(mode).map_or(self.flat, |index| self.blended[space][index])
    }

    fn scene_pipeline(&self, state: State) -> Result<vk::Pipeline> {
        let vertex = Shader::new(self.device, include_bytes!("scene.vert.spv"))?;
        let fragment = Shader::new(self.device, include_bytes!("scene.frag.spv"))?;
        let stages = [
            vertex.stage(vk::SHADER_STAGE_VERTEX_BIT),
            fragment.stage(vk::SHADER_STAGE_FRAGMENT_BIT),
        ];
        let attributes = [
            attribute(0, 0, vk::FORMAT_R32G32B32_SFLOAT, 0),
            attribute(
                1,
                0,
                vk::FORMAT_R8G8B8A8_UNORM,
                std::mem::offset_of!(Vertex, color) as u32,
            ),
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
        let mut attributes = [attribute(0, 0, vk::FORMAT_R32G32B32_SFLOAT, 0); 6];
        attributes[1] = attribute(
            1,
            0,
            vk::FORMAT_R8G8B8A8_UNORM,
            std::mem::offset_of!(Vertex, color) as u32,
        );
        for (i, entry) in attributes[2..].iter_mut().enumerate() {
            *entry = attribute(
                2 + i as u32,
                1,
                vk::FORMAT_R32G32B32A32_SFLOAT,
                (i * 16) as u32,
            );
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
        // An advanced operation replaces the factor equation for
        // both color and alpha; the factors above stay valid
        // enumerants the operation ignores. The fragment color is
        // straight and the framebuffer premultiplied, and
        // uncorrelated overlap weights the blend by source and
        // destination alpha exactly as the CPU composite does.
        #[cfg(feature = "blend-gpu")]
        let advanced = vk::PipelineColorBlendAdvancedStateCreateInfoEXT {
            src_premultiplied: 0,
            dst_premultiplied: 1,
            blend_overlap: 0,
            ..Default::default()
        };
        #[cfg(feature = "blend-gpu")]
        let blend = match state.advanced_op() {
            Some(op) => vk::PipelineColorBlendAttachmentState {
                color_blend_op: op,
                alpha_blend_op: op,
                ..blend
            },
            None => blend,
        };
        let color = vk::PipelineColorBlendStateCreateInfo {
            attachment_count: 1,
            p_attachments: &blend,
            ..Default::default()
        };
        #[cfg(feature = "blend-gpu")]
        let color = if state.advanced_op().is_some() {
            let mut color = color;
            color.p_next = std::ptr::addr_of!(advanced).cast();
            color
        } else {
            color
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
    drop_on_device!(self, device, {
        #[cfg(feature = "mesh3d")]
        {
            destroy_if_present(self.device, self.instanced, vk::destroy_pipeline);
            destroy_if_present(self.device, self.instanced_opaque, vk::destroy_pipeline);
        }
        #[cfg(feature = "blend-gpu")]
        for space in self.blended {
            for pipeline in space {
                destroy_if_present(self.device, pipeline, vk::destroy_pipeline);
            }
        }
        destroy_if_present(self.device, self.world_opaque, vk::destroy_pipeline);
        destroy_if_present(self.device, self.backdrop_opaque, vk::destroy_pipeline);
        destroy_if_present(self.device, self.flat_opaque, vk::destroy_pipeline);
        destroy_if_present(self.device, self.backdrop, vk::destroy_pipeline);
        destroy_if_present(self.device, self.world, vk::destroy_pipeline);
        vk::destroy_pipeline(self.device, self.flat, null());
        #[cfg(feature = "textures")]
        {
            destroy_if_present(self.device, self.tex_world, vk::destroy_pipeline);
            vk::destroy_pipeline(self.device, self.tex_flat, null());
            vk::destroy_pipeline_layout(self.device, self.tex_layout, null());
        }
        vk::destroy_pipeline_layout(self.device, self.layout, null());
        for variant in self.pass_variants {
            destroy_if_present(self.device, variant, vk::destroy_render_pass);
        }
        vk::destroy_render_pass(self.device, self.pass, null());
    });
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

fn render_pass(
    device: vk::Device,
    format: u32,
    layout: Attachments,
    plan: ClearPlan,
) -> Result<vk::RenderPass> {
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
        load_op: load_op(plan.clears_color()),
        store_op: vk::ATTACHMENT_STORE_OP_STORE,
        stencil_load_op: vk::ATTACHMENT_LOAD_OP_DONT_CARE,
        stencil_store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        initial_layout: vk::IMAGE_LAYOUT_UNDEFINED,
        final_layout: vk::IMAGE_LAYOUT_PRESENT_SRC,
        ..Default::default()
    };
    let depth = vk::AttachmentDescription {
        format: vk::FORMAT_D16_UNORM,
        load_op: load_op(plan.clears_depth()),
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
        p_depth_stencil_attachment: if layout.depth() { &depth_ref } else { null() },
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
        attachment_count: layout.count(),
        p_attachments: attachments.as_ptr(),
        subpass_count: 1,
        p_subpasses: &subpass,
        dependency_count: u32::from(layout.depth()),
        p_dependencies: &dependency,
        ..Default::default()
    };
    create(|out| unsafe { vk::create_render_pass(device, &info, null(), out) })
}

#[cfg(all(test, feature = "blend-gpu"))]
mod tests {
    use super::{State, blend_index};
    use crate::BlendMode;

    #[test]
    fn advanced_ops_cover_every_non_source_over_mode() {
        // VkBlendOp values from vulkan_core.h, multiply through
        // exclusion in BlendMode::ALL order.
        for (index, mode) in BlendMode::ALL.into_iter().enumerate() {
            let op = State::BlendWorld(mode).advanced_op();
            if mode.is_source_over() {
                assert_eq!(op, None);
                assert_eq!(blend_index(mode), None);
            } else {
                assert_eq!(op, Some(1_000_148_011 + index as u32), "{mode:?}");
                assert_eq!(blend_index(mode), Some(index - 1), "{mode:?}");
            }
            // Every space maps a mode to the same operation.
            assert_eq!(State::BlendFlat(mode).advanced_op(), op, "{mode:?}");
            assert_eq!(State::BlendBackdrop(mode).advanced_op(), op, "{mode:?}");
        }
        assert_eq!(State::World.advanced_op(), None);
        assert_eq!(State::OpaqueWorld.advanced_op(), None);
    }

    #[test]
    fn blended_variants_keep_their_space_depth_state() {
        for mode in BlendMode::ALL {
            assert!(!State::BlendFlat(mode).depth_test());
            assert!(!State::BlendFlat(mode).depth_write());
            assert!(State::BlendBackdrop(mode).depth_test());
            assert!(!State::BlendBackdrop(mode).depth_write());
            assert!(State::BlendWorld(mode).depth_test());
            assert!(State::BlendWorld(mode).depth_write());
            assert!(State::BlendFlat(mode).blend());
            assert!(State::BlendBackdrop(mode).blend());
            assert!(State::BlendWorld(mode).blend());
        }
    }
}
