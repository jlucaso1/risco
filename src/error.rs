/// A drawing, allocation or platform error.
///
/// A failed submission ends the session. Texture operations also end it on
/// [device loss](Self::DeviceLost) or [surface loss](Self::SurfaceLost).
/// Later calls return [`Presentation`](Self::Presentation). To recover, reopen
/// the window and recreate its textures. Geometry validation errors and
/// failed reservations leave previously drawn vertices intact. `Display`
/// prints a short line naming the cause. The variant docs state whether
/// the session survives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The requested count, size or byte total does not fit the supported
    /// limits. Use a smaller request and retry. The checked calls that
    /// return this leave their previous contents in place.
    CapacityOverflow,
    /// An allocation failed. Free memory or shrink the request, then retry.
    /// Checked reserve paths keep the previous contents on this failure.
    OutOfMemory,
    /// A [`crate::Mark`] or [`crate::RectId`] does not belong to the batch,
    /// or the geometry it pointed at was cleared or removed. Drop the
    /// handle, record a new mark or rectangle, and update that instead.
    /// The failed call leaves the batch unchanged.
    InvalidHandle,
    /// A required size is zero or a supplied buffer has the wrong length.
    /// This covers offscreen creation and resizing with a zero dimension
    /// and `Offscreen::write_straight` with a buffer that does not match
    /// the target. A failed resize keeps the old size and pixels and a
    /// failed conversion writes nothing.
    InvalidSize,
    /// The CPU offscreen path cannot draw this layer. It accepts flat
    /// layers and empty world or textured layers only. Submit a supported
    /// composition instead. `Offscreen::draw_composition` checks before it
    /// clears, so the target keeps its pixels on this error.
    UnsupportedLayer,
    /// Geometry failed validation. A coordinate is not finite, a size is
    /// negative where the call forbids it, or an edge runs past the finite
    /// range. Fix the values and retry. The canvas, clip and textured draw
    /// calls append nothing on this error.
    InvalidGeometry,
    /// The composition camera or an explicit view failed validation.
    /// Camera distance must be finite and greater than zero and pitch
    /// must be finite. An explicit view must be finite and affine with
    /// bottom row `(0, 0, 0, 1)`. `look_at` also returns this for a
    /// degenerate rig. Presentation validates the composition camera
    /// only for nonempty layers that use it and explicit views only
    /// for layers that would draw.
    InvalidCamera,
    /// The bitmap font definition, text, or scale failed validation, or
    /// a character has no glyph and the font has no fallback. Fix the
    /// font, text, or scale and retry.
    #[cfg(feature = "text")]
    InvalidText,
    /// The scalable font, glyph set, fallback, requested raster size or
    /// shaped provider output is invalid.
    #[cfg(any(feature = "vector-font", feature = "font-provider"))]
    InvalidFont,
    /// Window title or size is invalid, or the window size is not positive
    /// when a frame is presented. Fix the title or size and open again. A
    /// failed open creates no window. If this comes from presentation, the
    /// session has ended as the enum notes describe.
    InvalidWindow,
    /// No connection to a Wayland display could be opened. Start the
    /// compositor or fix the display environment, then open the window
    /// again. No window was created.
    WaylandUnavailable,
    /// The compositor lacks a required protocol, or the registry round
    /// trip failed while opening. Use a compositor that provides the core
    /// and window management protocols this crate needs, then open again.
    /// No window was created.
    MissingProtocol,
    /// Event dispatch or waiting failed, or a redraw handle outlived
    /// its window. End the session and open a new window if needed.
    Disconnected,
    /// The native redraw signal could not be created or signaled.
    /// The window remains usable and the caller may retry.
    #[cfg(feature = "wake")]
    Wake,
    /// A frame callback could not be created because the connection is in
    /// a failed state. Treat it like [`Error::Disconnected`]. End the
    /// session and open a new window if possible.
    FrameCallback,
    /// No usable surface or texture format was offered. This covers
    /// pixel and surface format choice on Vulkan, composite alpha
    /// choice, and a texture format without the features drawing
    /// needs. Use a device and driver that offer a supported format
    /// and open again.
    UnsupportedFormat,
    /// Vulkan offered no memory type that fits a required allocation.
    /// Retry on a different device or driver. The same device will offer
    /// the same types.
    UnsupportedMemory,
    /// The window or surface needed during open could not be created.
    /// No renderer was created. Fix the compositor or driver state and
    /// open again.
    SurfaceCreation,
    /// Presentation failed, or the renderer session already ended after an
    /// earlier failure. A renderer in this state does not touch the
    /// backend again. Drop it, open a new window, and recreate any texture
    /// handles there. [`Error::DeviceLost`] and [`Error::SurfaceLost`] end
    /// the session the same way when they come from a texture operation.
    Presentation,
    /// The host layer has no drawable available. No frame was submitted.
    /// Keep the renderer and retry the frame on the next display update.
    #[cfg(feature = "metal-host")]
    DrawableUnavailable,
    /// No compatible GPU was found. Check the device and driver before retrying.
    /// No renderer was created.
    NoDevice,
    /// The Vulkan swapchain no longer matches the surface, and recreating
    /// it did not settle within the attempts presentation makes. Reopen
    /// the session at the current window size so presentation builds a
    /// fresh swapchain.
    OutOfDate,
    /// The Vulkan driver returned inconsistent enumeration data, such as a
    /// count that grew past the buffer the call sized for it, or a memory
    /// type count past the reported limit. Treat it as a driver fault.
    /// Reopening may work on another driver. The failed call created no
    /// usable object.
    InvalidDeviceData,
    /// The GPU device was lost. The renderer session is
    /// over. Drop the renderer, open a new window, and create new texture
    /// handles there. Handles from the lost session stay invalid.
    DeviceLost,
    /// The window surface was lost. The renderer session is over. Drop
    /// the renderer, open a new window, and create new texture handles
    /// there. Handles from the lost session stay invalid.
    SurfaceLost,
    /// A Vulkan call returned a result code that this crate does not map
    /// to a specific variant. The payload is the raw `VkResult` value as
    /// an `i32`. Recovery depends on the code. If it came from
    /// presentation, the session has ended, so reopen the window.
    Vulkan(i32),
    /// Image data does not match its declared size, an edit rectangle
    /// does not fit the image, the image is larger than the device
    /// limit for textures, or a texture update was given a different
    /// image than the one it was created from. Fix the size or the
    /// rectangle, shrink the image, or pass the original image. A
    /// failed edit leaves the pixels unchanged, and the renderer stays
    /// usable after a texture call fails this way.
    #[cfg(feature = "image")]
    InvalidImage,
    /// A texture handle does not belong to this renderer, was destroyed,
    /// or is an older generation of a reused slot. A texture call that
    /// fails this way leaves the renderer usable. Presentation that
    /// fails this way ends the session, so recovery there means
    /// reopening the window and creating new textures in that session.
    #[cfg(feature = "textures")]
    InvalidTexture,
    /// A batch carries a non-source-over blend mode this target
    /// cannot draw: a world layer on the CPU targets, or any
    /// layer on a Vulkan renderer without the `blend-gpu`
    /// feature or a device offering coherent advanced blending,
    /// whose fixed-function blending cannot express the mode
    /// over a translucent backdrop. A renderer on borrowed
    /// Vulkan handles also reports this, because host enablement
    /// of the extension cannot be queried. Draw the batch as a
    /// flat or backdrop layer on `Offscreen` or `SurfaceMut`, or
    /// set it back to `BlendMode::SourceOver`. The composition
    /// is rejected before anything draws and the renderer
    /// session stays usable. Requires the `blend` feature.
    #[cfg(feature = "blend")]
    UnsupportedBlend,
    /// A tile position outside the grid was asked to render.
    /// The grid position is wrong, not the document: check it
    /// against the grid columns and rows and retry. Nothing
    /// was drawn or delivered. Requires the `tiles` feature.
    #[cfg(feature = "tiles")]
    InvalidTile,
    /// The clipboard could not be read or written: no selection,
    /// an unsupported or oversized payload, invalid text, or the
    /// platform refused the transfer. The window stays usable;
    /// retry after a fresh focus or press. Requires the
    /// `clipboard` feature.
    #[cfg(feature = "clipboard")]
    Clipboard,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self {
            Self::CapacityOverflow => "capacity overflow. The request exceeds the supported limits",
            Self::OutOfMemory => "out of memory. An allocation failed",
            Self::InvalidHandle => {
                "invalid handle. The mark or rectangle is stale or from another batch"
            }
            Self::InvalidSize => "invalid size. A dimension is zero or a buffer length mismatches",
            Self::UnsupportedLayer => "unsupported layer. This target cannot draw the layer",
            Self::InvalidGeometry => {
                "invalid geometry. A coordinate, size, or transform failed validation"
            }
            Self::InvalidCamera => {
                "invalid camera or view. Distance, pitch, or view matrix failed validation"
            }
            #[cfg(feature = "text")]
            Self::InvalidText => {
                "invalid text or bitmap font. Definition, scale, or glyph fallback is invalid"
            }
            #[cfg(any(feature = "vector-font", feature = "font-provider"))]
            Self::InvalidFont => {
                "invalid font. The font, glyph set, fallback, or size failed validation"
            }
            Self::InvalidWindow => {
                "invalid window. The title is invalid or the window size is not positive"
            }
            Self::WaylandUnavailable => "no Wayland display connection was available",
            Self::MissingProtocol => "a required Wayland protocol is unavailable",
            Self::Disconnected => "the window closed or event dispatch failed",
            #[cfg(feature = "wake")]
            Self::Wake => "could not create or send a window redraw signal",
            Self::FrameCallback => "frame callback creation failed after a connection failure",
            Self::UnsupportedFormat => "no supported pixel, surface, or texture format was offered",
            Self::UnsupportedMemory => "no Vulkan memory type fits the required allocation",
            Self::SurfaceCreation => "window or surface creation failed",
            Self::Presentation => {
                "presentation failed or the session has ended. Reopen the window to recover"
            }
            #[cfg(feature = "metal-host")]
            Self::DrawableUnavailable => "no drawable available. Retry the frame",
            Self::NoDevice if cfg!(any(feature = "metal", feature = "metal-host")) => {
                "no compatible GPU found"
            }
            Self::NoDevice => "no Vulkan device met the requirements",
            Self::OutOfDate => {
                "the swapchain stayed out of date. Reopen at the current window size"
            }
            Self::InvalidDeviceData => "the driver returned inconsistent device data",
            Self::DeviceLost => "device lost. Reopen the window and recreate textures",
            Self::SurfaceLost => "window surface lost. Reopen the window and recreate textures",
            Self::Vulkan(code) => return write!(f, "unmapped Vulkan result {code}"),
            #[cfg(feature = "image")]
            Self::InvalidImage => {
                "invalid image. The size is wrong or the image is not the texture source"
            }
            #[cfg(feature = "textures")]
            Self::InvalidTexture => {
                "invalid texture handle. It is stale, destroyed, or from another renderer"
            }
            #[cfg(feature = "blend")]
            Self::UnsupportedBlend => {
                "unsupported blend mode. This target cannot draw the batch blend mode"
            }
            #[cfg(feature = "tiles")]
            Self::InvalidTile => "invalid tile. The tile position is outside the grid",
            #[cfg(feature = "clipboard")]
            Self::Clipboard => {
                "clipboard transfer failed. No usable selection or the platform refused it"
            }
        };
        f.write_str(text)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn vulkan_display_keeps_the_numeric_payload() {
        assert_eq!(Error::Vulkan(-3).to_string(), "unmapped Vulkan result -3");
        assert_eq!(Error::Vulkan(7).to_string(), "unmapped Vulkan result 7");
    }

    #[test]
    fn key_displays_name_valid_causes() {
        let device = Error::NoDevice.to_string();
        if cfg!(any(feature = "metal", feature = "metal-host")) {
            assert!(!device.contains("Vulkan"), "{device}");
        } else {
            assert_eq!(device, "no Vulkan device met the requirements");
        }
        let camera = Error::InvalidCamera.to_string();
        assert!(camera.contains("camera or view"), "{camera}");
        let size = Error::InvalidSize.to_string();
        assert!(size.contains("buffer length"), "{size}");
        #[cfg(feature = "textures")]
        {
            let texture = Error::InvalidTexture.to_string();
            assert!(texture.contains("another renderer"), "{texture}");
            assert!(!texture.contains("create"), "{texture}");
        }
        let disconnected = Error::Disconnected.to_string();
        assert!(!disconnected.contains("Wayland"), "{disconnected}");
        #[cfg(feature = "text")]
        assert!(
            Error::InvalidText.to_string().contains("bitmap font"),
            "bitmap font"
        );
        assert!(
            Error::Presentation
                .to_string()
                .contains("Reopen the window"),
            "present"
        );
    }
}
