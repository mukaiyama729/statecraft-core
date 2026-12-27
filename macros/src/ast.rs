use proc_macro::{Delimiter, TokenStream, TokenTree};

use crate::token_utils::{
    is_ident, is_punct, skip_angle_brackets, split_top_level_commas, tokens_to_string,
};

pub(crate) struct ParsedFn {
    pub(crate) doc_attrs: Vec<String>,
    pub(crate) vis: String,
    pub(crate) is_async: bool,
    pub(crate) name: String,
    pub(crate) params: Vec<Vec<TokenTree>>,
    pub(crate) ret_tokens: Vec<TokenTree>,
    pub(crate) ret_type: String,
    pub(crate) original_item: String,
}

impl ParsedFn {
    pub(crate) fn parse(item: TokenStream) -> Result<Self, String> {
        let tokens: Vec<TokenTree> = item.clone().into_iter().collect();
        let mut idx = 0;
        let doc_attrs = consume_outer_attrs_collect_docs(&tokens, &mut idx)?;
        let vis = consume_visibility(&tokens, &mut idx);

        if idx < tokens.len() && is_ident(&tokens[idx], "const") {
            idx += 1;
        }

        let is_async = if idx < tokens.len() && is_ident(&tokens[idx], "async") {
            idx += 1;
            true
        } else {
            false
        };

        if idx >= tokens.len() || !is_ident(&tokens[idx], "fn") {
            return Err("expected `fn` or `async fn` item".into());
        }
        idx += 1;

        let Some(TokenTree::Ident(fn_ident)) = tokens.get(idx) else {
            return Err("expected function name identifier".into());
        };
        let name = fn_ident.to_string();
        idx += 1;

        if idx < tokens.len() && is_punct(&tokens[idx], '<') {
            skip_angle_brackets(&tokens, &mut idx)?;
        }

        let Some(TokenTree::Group(param_group)) = tokens.get(idx) else {
            return Err("expected function parameter list `(...)`".into());
        };
        if param_group.delimiter() != Delimiter::Parenthesis {
            return Err("expected `(...)` parameter list".into());
        }
        let params: Vec<Vec<TokenTree>> = split_top_level_commas(param_group.stream())
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        idx += 1;

        if idx >= tokens.len() {
            return Err("expected function body `{ ... }`".into());
        }

        let body_idx = tokens.len() - 1;
        let TokenTree::Group(body_group) = &tokens[body_idx] else {
            return Err("expected function body `{ ... }` at end of item".into());
        };
        if body_group.delimiter() != Delimiter::Brace {
            return Err("expected `{ ... }` function body".into());
        }

        let (ret_tokens, ret_type) = parse_return_slice(&tokens[idx..body_idx], true)?;

        Ok(Self {
            doc_attrs,
            vis,
            is_async,
            name,
            params,
            ret_tokens,
            ret_type,
            original_item: item.to_string(),
        })
    }

    pub(crate) fn vis_prefix(&self) -> String {
        if self.vis.is_empty() {
            String::new()
        } else {
            format!("{} ", self.vis)
        }
    }

    pub(crate) fn docs_joined(&self) -> String {
        self.doc_attrs.join("\n")
    }
}

pub(crate) struct ParsedMethod {
    pub(crate) vis: String,
    pub(crate) is_async: bool,
    pub(crate) name: String,
    pub(crate) params: Vec<Vec<TokenTree>>,
    pub(crate) ret_tokens: Vec<TokenTree>,
    pub(crate) ret_type: String,
    pub(crate) has_explicit_return: bool,
}

pub(crate) struct ParsedImpl {
    pub(crate) type_path: String,
    pub(crate) base_ident: String,
    pub(crate) methods: Vec<ParsedMethod>,
    pub(crate) original_impl: String,
}

impl ParsedImpl {
    pub(crate) fn parse(item: TokenStream) -> Result<Self, String> {
        let original_impl = item.to_string();
        let tokens: Vec<TokenTree> = item.into_iter().collect();
        let mut idx = 0;

        let _ = consume_outer_attrs_collect_docs(&tokens, &mut idx)?;

        if idx >= tokens.len() || !is_ident(&tokens[idx], "impl") {
            return Err("notifier macro must be applied to an `impl Type { ... }` block".into());
        }
        idx += 1;

        if idx < tokens.len() && is_punct(&tokens[idx], '<') {
            return Err("notifier macro does not support generic `impl<...>` blocks".into());
        }

        let body_idx = tokens.len().checked_sub(1).ok_or("empty impl block")?;
        let TokenTree::Group(body_group) = &tokens[body_idx] else {
            return Err("expected `{ ... }` body in `impl` block".into());
        };
        if body_group.delimiter() != Delimiter::Brace {
            return Err("expected `{ ... }` body in `impl` block".into());
        }

        let type_tokens = &tokens[idx..body_idx];
        if type_tokens.is_empty() || type_tokens.iter().any(|t| is_ident(t, "for")) {
            return Err("notifier macro must be placed on an inherent `impl MyType { ... }`".into());
        }

        let type_path = tokens_to_string(type_tokens);
        let base_ident = type_tokens
            .iter()
            .rev()
            .find_map(|t| match t {
                TokenTree::Ident(id) => Some(id.to_string()),
                _ => None,
            })
            .ok_or("could not determine notifier type identifier")?;

        let body_tokens: Vec<TokenTree> = body_group.stream().into_iter().collect();
        let methods = parse_impl_methods(&body_tokens)?;

        Ok(Self {
            type_path,
            base_ident,
            methods,
            original_impl,
        })
    }
}

fn parse_impl_methods(body_tokens: &[TokenTree]) -> Result<Vec<ParsedMethod>, String> {
    let mut methods = Vec::new();
    let mut idx = 0;

    while idx < body_tokens.len() {
        let _ = consume_outer_attrs_collect_docs(body_tokens, &mut idx)?;
        if idx >= body_tokens.len() {
            break;
        }

        let raw_vis = consume_visibility(body_tokens, &mut idx);
        let vis = if raw_vis.is_empty() {
            "pub".to_string()
        } else {
            raw_vis
        };

        if idx < body_tokens.len() && is_ident(&body_tokens[idx], "const") {
            idx += 1;
        }

        let is_async = if idx < body_tokens.len() && is_ident(&body_tokens[idx], "async") {
            idx += 1;
            true
        } else {
            false
        };

        if idx >= body_tokens.len() || !is_ident(&body_tokens[idx], "fn") {
            // Skip non-method items (e.g., associated consts) up to `;`
            while idx < body_tokens.len() && !is_punct(&body_tokens[idx], ';') {
                idx += 1;
            }
            idx += 1;
            continue;
        }
        idx += 1;

        let Some(TokenTree::Ident(fn_id)) = body_tokens.get(idx) else {
            return Err("expected method name after `fn`".into());
        };
        let name = fn_id.to_string();
        idx += 1;

        if idx < body_tokens.len() && is_punct(&body_tokens[idx], '<') {
            skip_angle_brackets(body_tokens, &mut idx)?;
        }

        let Some(TokenTree::Group(param_group)) = body_tokens.get(idx) else {
            return Err(format!("expected parameters on method `{name}`"));
        };
        let params: Vec<Vec<TokenTree>> = split_top_level_commas(param_group.stream())
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        idx += 1;

        let ret_start = idx;
        while idx < body_tokens.len() {
            if let TokenTree::Group(g) = &body_tokens[idx]
                && g.delimiter() == Delimiter::Brace
            {
                break;
            }
            idx += 1;
        }
        if idx >= body_tokens.len() {
            return Err(format!("missing body for method `{name}`"));
        }

        let raw_ret = &body_tokens[ret_start..idx];
        idx += 1; // consume `{ ... }` body

        let has_explicit_return = !raw_ret.is_empty();
        let (ret_tokens, ret_type) = parse_return_slice(raw_ret, false)?;

        methods.push(ParsedMethod {
            vis,
            is_async,
            name,
            params,
            ret_tokens,
            ret_type,
            has_explicit_return,
        });
    }

    Ok(methods)
}

fn consume_outer_attrs_collect_docs(
    tokens: &[TokenTree],
    idx: &mut usize,
) -> Result<Vec<String>, String> {
    let mut docs = Vec::new();
    while *idx < tokens.len() && is_punct(&tokens[*idx], '#') {
        if *idx + 1 >= tokens.len() {
            return Err("incomplete outer attribute".into());
        }
        let attr_str = format!("#{}", tokens[*idx + 1]);
        if attr_str.starts_with("#[doc") {
            docs.push(attr_str);
        }
        *idx += 2;
    }
    Ok(docs)
}

fn consume_visibility(tokens: &[TokenTree], idx: &mut usize) -> String {
    let mut parts = Vec::new();
    if *idx < tokens.len() && is_ident(&tokens[*idx], "pub") {
        parts.push("pub".to_string());
        *idx += 1;
        if *idx < tokens.len()
            && let TokenTree::Group(g) = &tokens[*idx]
            && g.delimiter() == Delimiter::Parenthesis
        {
            parts.push(g.to_string());
            *idx += 1;
        }
    }
    parts.join("")
}

fn parse_return_slice(
    raw_ret: &[TokenTree],
    strict: bool,
) -> Result<(Vec<TokenTree>, String), String> {
    if raw_ret.is_empty() {
        Ok((Vec::new(), "()".to_string()))
    } else if raw_ret.len() >= 2 && is_punct(&raw_ret[0], '-') && is_punct(&raw_ret[1], '>') {
        let slice = raw_ret[2..].to_vec();
        let s = tokens_to_string(&slice);
        Ok((slice, s))
    } else if strict {
        Err("expected `-> ReturnType` before function body".into())
    } else {
        Ok((Vec::new(), "()".to_string()))
    }
}
