/// A drawing, allocation or platform error.
///
/// A failed presentation ends the session. Texture operations also end it on
/// [device loss](Self::DeviceLost) or [surface loss](Self::SurfaceLost).
/// Later calls return [`Presentation`](Self::Presentation). To recover, reopen
/// the window and recreate its textures. Geometry validation errors and
/// failed reservations leave previously drawn vertices intact.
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
    /// A target size is zero where a nonzero size is required. Retry with
    /// a nonzero width and height. A failed resize keeps the old size and
    /// pixels.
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
    /// The camera cannot be projected. Distance must be finite and greater
    /// than zero, and pitch must be finite. Fix the camera and retry.
    /// Presentation checks the camera only for a nonempty world layer.
    InvalidCamera,
    /// Text or font data failed validation, the scale is not positive and
    /// finite, or a character has no glyph and the font has no fallback.
    /// Fix the font, text or scale and retry.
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
    /// The Wayland connection failed during dispatch. The window is not
    /// usable after this error. End the session and open a new window if
    /// the compositor is available again.
    Disconnected,
    /// A frame callback could not be created because the connection is in
    /// a failed state. Treat it like [`Error::Disconnected`]. End the
    /// session and open a new window if possible.
    FrameCallback,
    /// EGL display setup failed while opening the renderer. No renderer
    /// was created. Fix the driver setup or retry on a working device.
    EglUnavailable,
    /// No usable surface or texture format was offered. This covers EGL
    /// config choice, Vulkan surface format and composite alpha choice,
    /// and a texture format without the features drawing needs. Use a
    /// device and driver that offer a supported format and open again.
    UnsupportedFormat,
    /// The OpenGL context did not pass the setup checks this crate makes
    /// after creation. No renderer was created. Use a driver that provides
    /// the desktop OpenGL profile the default backend requires, then open
    /// again.
    UnsupportedProfile,
    /// Vulkan offered no memory type that fits a required allocation.
    /// Retry on a different device or driver. The same device will offer
    /// the same types.
    UnsupportedMemory,
    /// A Wayland surface or toplevel, or an EGL window surface, could not
    /// be created, or the context could not be made current during open.
    /// No renderer was created. Fix the compositor or driver state and
    /// open again.
    SurfaceCreation,
    /// The EGL context could not be created while opening the renderer.
    /// No renderer was created. Fix the driver state and open again.
    ContextCreation,
    /// OpenGL reported an error during a draw that is neither a context
    /// loss nor a capability the caller can fix. If this comes from
    /// presentation, the renderer session has ended. Drop the renderer
    /// and open a new window to recover.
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
    /// or is an older generation of a reused slot. Drop the handle and
    /// create a new texture on the current renderer. The renderer stays
    /// usable after a texture call fails this way.
    #[cfg(feature = "textures")]
    InvalidTexture,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Error {}
