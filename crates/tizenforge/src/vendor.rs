//! Restores the vendor boot hook of TizenForge Root.

use crate::paths::{ROOT_BACKUP, ROOT_HOOK};
use crate::session::quote as q;
use tizenforge_root_core::vendor::encoded_hook;

/// Shell script that restores the vendor boot hook from its saved backup or from the fallback hook.
pub fn restore_script() -> String {
    let encoded = encoded_hook();
    format!(
        "if [ -f {backup} ]; then cp -f {backup} {pending}; else printf '%s' '{encoded}' | /usr/bin/base64 -d > {pending}; fi && chmod 0777 {pending} && mv -f {pending} {hook} && sync && echo restored",
        backup = q(ROOT_BACKUP),
        pending = q(&format!("{ROOT_HOOK}.tf.tmp")),
        hook = q(ROOT_HOOK),
    )
}
