use anyhow::Result;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::engine::Engine as _;
use tessera_utils::{
    channels::SenderWithContext, data::CopyDestination, input::options::Clipboard,
};

use super::copy_command::{CopyCommand, PendingClipboardCopy};
use crate::plugins::PluginInstruction;

pub(crate) enum ClipboardProvider {
    Command(CopyCommand),
    Osc52(Clipboard),
}

pub(crate) enum ClipboardWrite {
    Osc52(String),
    Command(PendingClipboardCopy),
}

#[derive(Debug)]
pub(crate) enum ClipboardCopyCompletion {
    Dispatched,
    Command(PendingClipboardCopy),
    Failed,
}

impl ClipboardProvider {
    pub(crate) fn set_content(
        &self,
        content: &str,
        to_plugin: Option<SenderWithContext<PluginInstruction>>,
    ) -> Result<ClipboardWrite> {
        match &self {
            ClipboardProvider::Command(command) => command
                .set(content.to_string(), to_plugin)
                .map(ClipboardWrite::Command),
            ClipboardProvider::Osc52(clipboard) => {
                let dest = match clipboard {
                    #[cfg(not(target_os = "macos"))]
                    Clipboard::Primary => 'p',
                    #[cfg(target_os = "macos")] // primary selection does not exist on macos
                    Clipboard::Primary => 'c',
                    Clipboard::System => 'c',
                };
                Ok(ClipboardWrite::Osc52(format!(
                    "\u{1b}]52;{};{}\u{1b}\\",
                    dest,
                    BASE64_STANDARD.encode(content)
                )))
            },
        }
    }

    pub(crate) fn as_copy_destination(&self) -> CopyDestination {
        match self {
            ClipboardProvider::Command(_) => CopyDestination::Command,
            ClipboardProvider::Osc52(clipboard) => match clipboard {
                Clipboard::Primary => CopyDestination::Primary,
                Clipboard::System => CopyDestination::System,
            },
        }
    }
}
