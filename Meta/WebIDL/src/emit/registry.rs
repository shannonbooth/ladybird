/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod serializable;

use crate::resolve::Model;
use serde_json::{Value, json};

pub fn registry(model: &Model<'_>) -> Result<Value, String> {
    Ok(json!({
        "serializable_dispatch": serializable::serializable_dispatch(model)?.into_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::read_libweb;
    use crate::resolve::Module;
    use std::path::Path;

    #[test]
    fn libweb_registry() {
        let libweb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb");
        let modules = read_libweb(&libweb)
            .unwrap()
            .into_iter()
            .map(Module::parse)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let model = Model::resolve(&modules).unwrap();
        let registry = registry(&model).unwrap();
        let id = |name: &str| model.interfaces[name].id.unwrap();

        let serializable = registry["serializable_dispatch"].as_str().unwrap();
        assert!(serializable.contains("is_exact_wrapper::<crate::web_rtc::rtc_certificate::RTCCertificate>"));
        assert!(serializable.contains("identifier: b\"Blob\""));
        assert!(!serializable.contains("identifier: b\"RTCCertificate\""));
        assert!(!serializable.contains("identifier: b\"Memory\""));
        assert!(serializable.contains(&format!(
            "matches!(interface_name, {} | {})",
            id("Memory"),
            id("RTCEncodedAudioFrame"),
        )));
    }
}
