#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    CapacityOverflow,
    OutOfMemory,
    InvalidHandle,
    InvalidSize,
    UnsupportedLayer,
    InvalidGeometry,
    InvalidCamera,
    #[cfg(feature = "text")]
    InvalidText,
    InvalidWindow,
    WaylandUnavailable,
    MissingProtocol,
    Disconnected,
    FrameCallback,
    EglUnavailable,
    UnsupportedFormat,
    UnsupportedProfile,
    UnsupportedMemory,
    SurfaceCreation,
    ContextCreation,
    DrawFailed,
    Presentation,
    NoDevice,
    OutOfDate,
    InvalidDeviceData,
    DeviceLost,
    SurfaceLost,
    Vulkan(i32),
    #[cfg(feature = "textures")]
    InvalidImage,
    #[cfg(feature = "textures")]
    InvalidTexture,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Error {}
