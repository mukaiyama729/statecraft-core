use proc_macro::{TokenStream, TokenTree};

use crate::token_utils::{is_ident, is_punct, split_top_level_commas, tokens_to_string};

pub(crate) struct FnProviderAttr {
    pub(crate) auto_dispose: bool,
    pub(crate) custom_name: Option<String>,
}

impl FnProviderAttr {
    pub(crate) fn parse(attr: TokenStream) -> Result<Self, String> {
        let mut result = Self {
            auto_dispose: false,
            custom_name: None,
        };

        for entry in split_top_level_commas(attr) {
            if entry.is_empty() {
                continue;
            }
            if entry.len() == 1 && is_ident(&entry[0], "auto_dispose") {
                result.auto_dispose = true;
                continue;
            }
            if entry.len() == 3
                && is_ident(&entry[0], "name")
                && is_punct(&entry[1], '=')
                && let TokenTree::Ident(val) = &entry[2]
            {
                result.custom_name = Some(val.to_string());
                continue;
            }
            return Err(
                "unsupported attribute argument; expected `auto_dispose` or `name = IDENT`".into(),
            );
        }

        Ok(result)
    }

    pub(crate) fn auto_dispose_chain(&self) -> &'static str {
        if self.auto_dispose {
            ".auto_dispose()"
        } else {
            ""
        }
    }
}

pub(crate) struct NotifierAttr {
    pub(crate) provider_name: Option<String>,
    pub(crate) auto_dispose: bool,
    pub(crate) init_expr: Option<String>,
}

impl NotifierAttr {
    pub(crate) fn parse(attr: TokenStream) -> Result<Self, String> {
        let mut result = Self {
            provider_name: None,
            auto_dispose: false,
            init_expr: None,
        };

        for entry in split_top_level_commas(attr) {
            if entry.is_empty() {
                continue;
            }
            if entry.len() == 1 && is_ident(&entry[0], "auto_dispose") {
                result.auto_dispose = true;
                continue;
            }
            if entry.len() == 1 && is_ident(&entry[0], "provider") {
                result.provider_name = Some(String::new());
                continue;
            }
            if entry.len() == 3
                && is_ident(&entry[0], "provider")
                && is_punct(&entry[1], '=')
                && let TokenTree::Ident(name_id) = &entry[2]
            {
                result.provider_name = Some(name_id.to_string());
                continue;
            }
            if entry.len() >= 3 && is_ident(&entry[0], "init") && is_punct(&entry[1], '=') {
                result.init_expr = Some(tokens_to_string(&entry[2..]));
                continue;
            }
            return Err(
                "unsupported notifier attribute; expected `provider [= NAME]`, `init = EXPR`, or `auto_dispose`"
                    .into(),
            );
        }

        Ok(result)
    }
}
