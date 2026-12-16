/// A drawing, allocation or platform error.
///
/// A failed presentation ends the session. Texture operations also end it on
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
    /// The scalable font, glyph set, fallback or requested raster size is invalid.
    #[cfg(feature = "vector-font")]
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
    /// Event dispatch or waiting failed on Wayland or Windows. The
    /// window is not usable after this error. End the session and open
    /// a new window when the platform is available again.
    Disconnected,
    /// A frame callback could not be created because the connection is in
    /// a failed state. Treat it like [`Error::Disconnected`]. End the
    /// session and open a new window if possible.
    FrameCallback,
    /// EGL display setup failed while opening the renderer. No renderer
    /// was created. Fix the driver setup or retry on a working device.
    EglUnavailable,
    /// No usable surface or texture format was offered. This covers
    /// pixel and surface format choice on EGL, WGL, and Vulkan,
    /// composite alpha choice, and a texture format without the
    /// features drawing needs. Use a device and driver that offer a
    /// supported format and open again.
    UnsupportedFormat,
    /// The OpenGL context lacks a capability the default backend
    /// requires. This is checked during and after context creation
    /// and covers a missing required extension such as separate
    /// blending. No renderer was created. Use a driver that provides
    /// the desktop OpenGL features the default backend requires, then
    /// open again.
    UnsupportedProfile,
    /// Vulkan offered no memory type that fits a required allocation.
    /// Retry on a different device or driver. The same device will offer
    /// the same types.
    UnsupportedMemory,
    /// The window, surface, or device context needed during open
    /// could not be created or made current. No renderer was created.
    /// Fix the compositor or driver state and open again.
    SurfaceCreation,
    /// The graphics context could not be created while opening the
    /// renderer. No renderer was created. Fix the driver state and
    /// open again.
    ContextCreation,
    /// OpenGL reported an error during drawing or texture operations
    /// that is neither a context loss nor a capability the caller can
    /// fix. If this comes from presentation, the renderer session has
    /// ended. Drop the renderer and open a new window to recover.
    DrawFailed,
    /// Presentation failed, or the renderer session already ended after an
    /// earlier failure. A renderer in this state does not touch the
    /// backend again. Drop it, open a new window, and recreate any texture
    /// handles there. [`Error::DeviceLost`] and [`Error::SurfaceLost`] end
    /// the session the same way when they come from a texture operation.
    Presentation,
    /// No Vulkan physical device met the requirements for opening. Use a
    /// machine with a supported Vulkan device and driver, then open again.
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
    /// The GPU device or OpenGL context was lost. The renderer session is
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
    /// Image data does not match its declared size, the image is larger
    /// than the device limit for textures, or a texture update was given
    /// a different image than the one it was created from. Fix the size,
    /// shrink the image, or pass the original image. The renderer stays
    /// usable after a texture call fails this way.
    #[cfg(feature = "textures")]
    InvalidImage,
    /// A texture handle does not belong to this renderer, was destroyed,
    /// or is an older generation of a reused slot. A texture call that
    /// fails this way leaves the renderer usable. Presentation that
    /// fails this way ends the session, so recovery there means
    /// reopening the window and creating new textures in that session.
    #[cfg(feature = "textures")]
    InvalidTexture,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
            #[cfg(feature = "vector-font")]
            Self::InvalidFont => {
                "invalid font. The font, glyph set, fallback, or size failed validation"
            }
            Self::InvalidWindow => {
                "invalid window. The title is invalid or the window size is not positive"
            }
            Self::WaylandUnavailable => "no Wayland display connection was available",
            Self::MissingProtocol => "a required Wayland protocol is unavailable",
            Self::Disconnected => "disconnected during event dispatch. The window is not usable",
            Self::FrameCallback => "frame callback creation failed after a connection failure",
            Self::EglUnavailable => "EGL display setup failed",
            Self::UnsupportedFormat => "no supported pixel, surface, or texture format was offered",
            Self::UnsupportedProfile => "the OpenGL context lacks a required capability",
            Self::UnsupportedMemory => "no Vulkan memory type fits the required allocation",
            Self::SurfaceCreation => "window or surface creation failed",
            Self::ContextCreation => "the graphics context could not be created",
            Self::DrawFailed => "an OpenGL operation reported an error",
            Self::Presentation => {
                "presentation failed or the session has ended. Reopen the window to recover"
            }
            Self::NoDevice => "no Vulkan device met the requirements",
            Self::OutOfDate => {
                "the swapchain stayed out of date. Reopen at the current window size"
            }
            Self::InvalidDeviceData => "the driver returned inconsistent device data",
            Self::DeviceLost => "device or context lost. Reopen the window and recreate textures",
            Self::SurfaceLost => "window surface lost. Reopen the window and recreate textures",
            Self::Vulkan(code) => return write!(f, "unmapped Vulkan result {code}"),
            #[cfg(feature = "textures")]
            Self::InvalidImage => {
                "invalid image. The size is wrong or the image is not the texture source"
            }
            #[cfg(feature = "textures")]
            Self::InvalidTexture => {
                "invalid texture handle. It is stale, destroyed, or from another renderer"
            }
        };
        f.write_str(text)
    }
}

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
        let context = Error::ContextCreation.to_string();
        assert!(!context.contains("EGL"), "{context}");
        assert!(
            Error::DrawFailed.to_string().contains("operation"),
            "draw failed"
        );
        assert!(
            Error::Presentation
                .to_string()
                .contains("Reopen the window"),
            "present"
        );
    }
}
