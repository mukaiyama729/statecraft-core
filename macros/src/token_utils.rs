use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};

pub(crate) fn is_punct(tt: &TokenTree, ch: char) -> bool {
    matches!(tt, TokenTree::Punct(p) if p.as_char() == ch)
}

pub(crate) fn is_ident(tt: &TokenTree, expected: &str) -> bool {
    matches!(tt, TokenTree::Ident(id) if id.to_string() == expected)
}

pub(crate) fn is_self_receiver(param: &[TokenTree]) -> bool {
    param.iter().any(|t| is_ident(t, "self"))
}

pub(crate) fn param_mentions_ident(param: &[TokenTree], ident_name: &str) -> bool {
    param.iter().any(|t| is_ident(t, ident_name))
}

pub(crate) fn skip_angle_brackets(tokens: &[TokenTree], idx: &mut usize) -> Result<(), String> {
    let mut depth = 0usize;
    while *idx < tokens.len() {
        if is_punct(&tokens[*idx], '<') {
            depth += 1;
        } else if is_punct(&tokens[*idx], '>') {
            depth -= 1;
            if depth == 0 {
                *idx += 1;
                return Ok(());
            }
        }
        *idx += 1;
    }
    Err("unclosed `<...>` generic parameter list".into())
}

pub(crate) fn split_top_level_commas(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = Vec::new();
    let mut current = Vec::new();
    let mut angle_depth = 0usize;

    for tt in stream {
        if is_punct(&tt, '<') {
            angle_depth += 1;
            current.push(tt);
        } else if is_punct(&tt, '>') && angle_depth > 0 {
            angle_depth -= 1;
            current.push(tt);
        } else if is_punct(&tt, ',') && angle_depth == 0 {
            parts.push(core::mem::take(&mut current));
        } else {
            current.push(tt);
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub(crate) fn tokens_to_string(tokens: &[TokenTree]) -> String {
    let mut s = TokenStream::new();
    s.extend(tokens.iter().cloned());
    s.to_string()
}

/// Extracts `<Arg1, Arg2, ...>` from a type ending in `TargetIdent<...>`.
pub(crate) fn extract_generic_args_of(
    tokens: &[TokenTree],
    target_ident: &str,
) -> Option<Vec<Vec<TokenTree>>> {
    let pos = tokens
        .iter()
        .rposition(|t| matches!(t, TokenTree::Ident(id) if id.to_string() == target_ident))?;
    let after = &tokens[pos + 1..];
    if after.is_empty() || !is_punct(&after[0], '<') {
        return None;
    }

    let mut depth = 0usize;
    let mut inner = Vec::new();
    for tt in after {
        if is_punct(tt, '<') {
            depth += 1;
            if depth > 1 {
                inner.push(tt.clone());
            }
        } else if is_punct(tt, '>') {
            depth -= 1;
            if depth == 0 {
                let inner_stream: TokenStream = inner.into_iter().collect();
                return Some(
                    split_top_level_commas(inner_stream)
                        .into_iter()
                        .filter(|a| !a.is_empty())
                        .collect(),
                );
            }
            inner.push(tt.clone());
        } else if depth >= 1 {
            inner.push(tt.clone());
        }
    }
    None
}

/// Matches an outer `Result<T, E>` (including path-qualified `core::result::Result<T, E>`).
pub(crate) fn extract_result_types(tokens: &[TokenTree]) -> Option<(String, String)> {
    let mut idx = 0;
    while idx + 2 < tokens.len()
        && matches!(&tokens[idx], TokenTree::Ident(_))
        && is_punct(&tokens[idx + 1], ':')
        && is_punct(&tokens[idx + 2], ':')
    {
        idx += 3;
    }
    if idx >= tokens.len() || !is_ident(&tokens[idx], "Result") {
        return None;
    }
    let args = extract_generic_args_of(&tokens[idx..], "Result")?;
    if args.len() != 2 {
        return None;
    }
    Some((tokens_to_string(&args[0]), tokens_to_string(&args[1])))
}

/// Extracts `(T, E)` from `emitter: StreamEmitter<T>` (defaulting `E` to `&'static str`)
/// or `emitter: StreamEmitter<T, E>`.
pub(crate) fn extract_emitter_types_from_param(
    param: &[TokenTree],
) -> Result<(String, String), String> {
    let colon = param
        .iter()
        .position(|t| is_punct(t, ':'))
        .ok_or("expected `emitter: StreamEmitter<T[, E]>`")?;
    let ty_tokens = &param[colon + 1..];
    let args = extract_generic_args_of(ty_tokens, "StreamEmitter")
        .ok_or("expected parameter of type `StreamEmitter<T>` or `StreamEmitter<T, E>`")?;
    match args.len() {
        1 => Ok((tokens_to_string(&args[0]), "&'static str".to_string())),
        2 => Ok((tokens_to_string(&args[0]), tokens_to_string(&args[1]))),
        _ => Err("`StreamEmitter` expects 1 or 2 generic type arguments".into()),
    }
}

pub(crate) fn to_screaming_snake_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let chars: Vec<char> = input.chars().collect();

    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            if !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        if ch.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_is_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if (prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_is_lower))
                && !out.ends_with('_')
            {
                out.push('_');
            }
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

pub(crate) fn compile_error(message: &str) -> TokenStream {
    let tokens = vec![
        TokenTree::Punct(Punct::new(':', Spacing::Joint)),
        TokenTree::Punct(Punct::new(':', Spacing::Alone)),
        TokenTree::Ident(Ident::new("core", Span::call_site())),
        TokenTree::Punct(Punct::new(':', Spacing::Joint)),
        TokenTree::Punct(Punct::new(':', Spacing::Alone)),
        TokenTree::Ident(Ident::new("compile_error", Span::call_site())),
        TokenTree::Punct(Punct::new('!', Spacing::Alone)),
        TokenTree::Group(Group::new(
            Delimiter::Parenthesis,
            TokenTree::Literal(Literal::string(message)).into(),
        )),
        TokenTree::Punct(Punct::new(';', Spacing::Alone)),
    ];
    tokens.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::to_screaming_snake_case;

    #[test]
    fn converts_snake_and_camel_case_to_screaming_snake() {
        assert_eq!(to_screaming_snake_case("power_save_mode"), "POWER_SAVE_MODE");
        assert_eq!(to_screaming_snake_case("MotorController"), "MOTOR_CONTROLLER");
        assert_eq!(to_screaming_snake_case("ImuADCReader"), "IMU_ADC_READER");
    }
}
