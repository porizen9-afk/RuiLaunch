use super::{field, Manager, Res, Value, RENDER};

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum Graphics {
    #[default]
    Keep,
    Vulkan,
    DirectX,
    Saved,
}
impl Graphics {
    pub fn next(self) -> Self {
        match self {
            Self::Keep => Self::Vulkan,
            Self::Vulkan => Self::DirectX,
            Self::DirectX => Self::Saved,
            Self::Saved => Self::Keep,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "Как в MuMu",
            Self::Vulkan => "Vulkan",
            Self::DirectX => "DirectX",
            Self::Saved => "Из копии",
        }
    }
    fn accepts(self, s: &str) -> bool {
        match self {
            Self::Vulkan => matches!(s, "vk" | "vulkan"),
            Self::DirectX => matches!(s, "dx" | "dx11" | "d3d11" | "directx" | "directx11"),
            _ => false,
        }
    }
    // Read the allowed tokens of this specific setting. Never guess a DirectX
    // spelling or send a localized description as a command argument.
    fn option(self, info: &Value) -> Option<String> {
        let meta = info.get(RENDER).unwrap_or(info);
        for key in [
            "options",
            "values",
            "option_values",
            "optional_values",
            "choices",
            "enums",
            "enum",
            "optional",
            "select",
            "value_list",
            "range",
            "items",
        ] {
            let Some(list) = meta.get(key) else { continue };
            match list {
                Value::Array(values) => {
                    for entry in values {
                        if let Some(s) = entry
                            .as_str()
                            .or_else(|| entry.get("value")?.as_str())
                            .filter(|s| self.accepts(s))
                        {
                            return Some(s.to_owned());
                        }
                    }
                }
                Value::Object(map) => {
                    if let Some(token) = map.keys().find(|k| self.accepts(k)) {
                        return Some(token.clone());
                    }
                }
                _ => {}
            }
        }
        None
    }
    pub(super) fn select(
        self,
        m: &impl Manager,
        current: Option<&String>,
        saved: Option<&String>,
    ) -> Res<Option<String>> {
        if self == Self::Keep {
            return Ok(None);
        }
        let current =
            current.ok_or("В этой версии MuMu графика недоступна. Выберите «Как в MuMu».")?;
        if self == Self::Saved {
            return saved
                .cloned()
                .map(Some)
                .ok_or("Копии графики пока нет. Выберите «Как в MuMu».".into());
        }
        if self.accepts(current) {
            return Ok(Some(current.clone()));
        }
        if let Some(val) = saved.filter(|s| self.accepts(s)) {
            return Ok(Some(val.clone()));
        }
        let option = m
            .call(&["setting", "-v", m.instance().id(), "-k", RENDER, "-i"])
            .ok()
            .and_then(|v| self.option(&v));
        option.map(Some).ok_or_else(||format!("MuMu не подтвердил {}. Выберите «Как в MuMu» или смените графику в самом эмуляторе.",self.label()))
    }
}
pub(super) fn valid(s: &str) -> bool {
    Graphics::DirectX.accepts(s)
        || Graphics::Vulkan.accepts(s)
        || matches!(s, "auto" | "gl" | "opengl" | "gles" | "dx12" | "d3d12")
}
pub fn renderer(v: &Value) -> Option<String> {
    field(v, RENDER).filter(|s| valid(s))
}
#[test]
fn only_advertised_driver_tokens() {
    use serde_json::json;
    let v = json!({"renderer_mode":{"options":[{"value":"vk"},"d3d11","dx;ignore"]}});
    assert_eq!(Graphics::DirectX.option(&v).as_deref(), Some("d3d11"));
    assert_eq!(Graphics::Vulkan.option(&v).as_deref(), Some("vk"));
    assert_eq!(
        Graphics::Vulkan.option(
            &json!({"renderer_mode":{"description":"vk","values":["vk -k"]},"options":["vk"]})
        ),
        None
    );
    assert!(!valid("vk;cmd"));
    assert_eq!(Graphics::Keep.next().next().next().next(), Graphics::Keep);
}
