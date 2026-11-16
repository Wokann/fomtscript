use super::{constant_expr, validate_macro_name, Options};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PreprocessError {
    #[error("line {line}: invalid macro name '{name}'")]
    InvalidMacroName { line: usize, name: String },
    #[error("line {line}: malformed preprocessor directive: {message}")]
    Malformed { line: usize, message: String },
    #[error("line {line}: unexpected #{directive}")]
    Unexpected { line: usize, directive: String },
    #[error("line {line}: duplicate #else in the same conditional block")]
    DuplicateElse { line: usize },
    #[error("line {line}: #elif after #else")]
    ElifAfterElse { line: usize },
    #[error("unterminated conditional block opened on line {line}")]
    Unterminated { line: usize },
}

#[derive(Clone, Debug)]
pub(crate) struct Macro {
    parameters: Option<Vec<String>>,
    replacement: Vec<Token>,
}
pub(crate) type Macros = HashMap<String, Macro>;

#[derive(Clone, Debug)]
struct Token {
    text: String,
    trivia: bool,
    identifier: bool,
    hidden: HashSet<String>,
}
impl Token {
    fn new(text: &str, trivia: bool, identifier: bool) -> Self {
        Self {
            text: text.into(),
            trivia,
            identifier,
            hidden: HashSet::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct Conditional {
    line: usize,
    parent_active: bool,
    branch_taken: bool,
    active: bool,
    saw_else: bool,
}

/// Expand tokens, preserving comments, literals and physical diagnostic lines.
/// File loading is owned by the caller, not by this preprocessor.
pub fn preprocess(source: &str, options: &Options) -> Result<String, PreprocessError> {
    preprocess_inner(source, options, &Macros::new()).map(|(text, _)| text)
}

// Charmap records are not C tokens: a mapped quote or comment delimiter must
// remain ordinary data. Only directive lines participate in preprocessing.
pub(crate) fn conditionals_only(
    source: &str,
    options: &Options,
) -> Result<String, PreprocessError> {
    let mut macros = Macros::new();
    for (name, value) in &options.defines {
        macros.insert(
            name.clone(),
            Macro {
                parameters: None,
                replacement: tokenize(value, &mut false, 0)?,
            },
        );
    }
    let mut stack: Vec<Conditional> = Vec::new();
    let mut output = String::new();
    for (index, raw) in source.split_inclusive('\n').enumerate() {
        if let Some(directive) = raw.trim_start().strip_prefix('#') {
            handle_directive(directive.trim(), index + 1, &mut macros, &mut stack)?;
            if raw.ends_with('\n') {
                output.push('\n');
            }
        } else if stack.last().is_none_or(|c| c.active) {
            output.push_str(raw);
        } else if raw.ends_with('\n') {
            output.push('\n');
        }
    }
    if let Some(frame) = stack.last() {
        return Err(PreprocessError::Unterminated { line: frame.line });
    }
    Ok(output)
}
pub(crate) fn preprocess_with_macros(
    source: &str,
    options: &Options,
    macros: &Macros,
) -> Result<String, PreprocessError> {
    preprocess_inner(source, options, macros).map(|(text, _)| text)
}
pub(crate) fn preprocess_constant_header(
    source: &str,
    options: &Options,
) -> Result<(String, Macros), PreprocessError> {
    let (source, macros) = preprocess_inner(source, options, &Macros::new())?;
    let mut tokens = tokenize(&source, &mut false, 1)?;
    for token in &mut tokens {
        if token.trivia && (token.text.starts_with("/*") || token.text.starts_with("//")) {
            token.text = token
                .text
                .chars()
                .map(|c| if c == '\n' { c } else { ' ' })
                .collect();
        }
    }
    Ok((render(&tokens), macros))
}

fn preprocess_inner(
    source: &str,
    options: &Options,
    inherited: &Macros,
) -> Result<(String, Macros), PreprocessError> {
    let mut macros = inherited.clone();
    for (name, replacement) in &options.defines {
        macros.insert(
            name.clone(),
            Macro {
                parameters: None,
                replacement: tokenize(replacement, &mut false, 0)?,
            },
        );
    }
    let mut stack: Vec<Conditional> = Vec::new();
    let mut output = String::with_capacity(source.len());
    let mut physical = source.split_inclusive('\n').enumerate();
    let mut in_comment = false;
    let mut pending = Vec::new();
    let mut pending_line = 1;
    while let Some((index, raw)) = physical.next() {
        let line = index + 1;
        let mut logical = raw.to_owned();
        let mut continued_lines = 0;
        while logical.ends_with("\\\n") || logical.ends_with("\\\r\n") {
            let ending = if logical.ends_with("\\\r\n") { 3 } else { 2 };
            logical.truncate(logical.len() - ending);
            let Some((_, next)) = physical.next() else {
                break;
            };
            logical.push_str(next);
            continued_lines += 1;
        }
        let tokens = tokenize(&logical, &mut in_comment, line)?;
        let active = stack.last().is_none_or(|c| c.active);
        let first = tokens.iter().position(|t| !t.trivia);
        let is_directive = first.is_some_and(|i| tokens[i].text == "#");
        if is_directive {
            output.push_str(&render(&expand(
                std::mem::take(&mut pending),
                &macros,
                pending_line,
                0,
            )?));
            let directive: String = tokens[first.unwrap() + 1..]
                .iter()
                .map(|t| if t.trivia { " " } else { &t.text })
                .collect();
            handle_directive(directive.trim(), line, &mut macros, &mut stack)?;
            if logical.ends_with('\n') {
                output.push('\n');
            }
        } else if active {
            if pending.is_empty() {
                pending_line = line;
            }
            pending.extend(tokens);
        } else if logical.ends_with('\n') {
            output.push('\n');
        }
        for _ in 0..continued_lines {
            if active && !is_directive {
                pending.push(Token::new("\n", true, false));
            } else {
                output.push('\n');
            }
        }
    }
    if in_comment {
        return malformed(source.lines().count(), "unterminated block comment");
    }
    if let Some(frame) = stack.last() {
        return Err(PreprocessError::Unterminated { line: frame.line });
    }
    output.push_str(&render(&expand(pending, &macros, pending_line, 0)?));
    Ok((output, macros))
}
fn render(tokens: &[Token]) -> String {
    tokens.iter().map(|t| t.text.as_str()).collect()
}

fn tokenize(
    input: &str,
    in_comment: &mut bool,
    line: usize,
) -> Result<Vec<Token>, PreprocessError> {
    let mut tokens = Vec::new();
    let mut at = 0;
    let bytes = input.as_bytes();
    while at < input.len() {
        let start = at;
        let mut trivia = false;
        let mut identifier = false;
        if *in_comment {
            at = input[at..].find("*/").map_or(input.len(), |n| {
                *in_comment = false;
                at + n + 2
            });
            trivia = true;
        } else if input[at..].starts_with("/*") {
            *in_comment = true;
            at += 2;
            at = input[at..].find("*/").map_or(input.len(), |n| {
                *in_comment = false;
                at + n + 2
            });
            trivia = true;
        } else if input[at..].starts_with("//") {
            at = input[at..].find('\n').map_or(input.len(), |n| at + n);
            trivia = true;
        } else if bytes[at].is_ascii_whitespace() {
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            trivia = true;
        } else if matches!(bytes[at], b'"' | b'\'') {
            let quote = bytes[at];
            at += 1;
            while at < bytes.len() && bytes[at] != quote {
                if bytes[at] == b'\\' {
                    at += 1;
                }
                at += 1;
            }
            if at >= bytes.len() {
                return malformed(line, "unterminated quoted token");
            }
            at += 1;
        } else if bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_' {
            identifier = !bytes[at].is_ascii_digit();
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                at += 1;
            }
        } else {
            at += input[at..].chars().next().unwrap().len_utf8();
        }
        tokens.push(Token::new(&input[start..at], trivia, identifier));
    }
    Ok(tokens)
}

fn define(args: &str, line: usize, macros: &mut Macros) -> Result<(), PreprocessError> {
    let tokens = tokenize(args, &mut false, line)?;
    let Some(name) = tokens.first().filter(|t| t.identifier) else {
        return malformed(line, "expected macro name");
    };
    validate_macro_name(&name.text, line)?;
    let mut at = 1;
    let parameters = if tokens.get(at).is_some_and(|t| t.text == "(") {
        at += 1;
        let mut parameters = Vec::new();
        loop {
            while tokens.get(at).is_some_and(|t| t.trivia) {
                at += 1;
            }
            if tokens.get(at).is_some_and(|t| t.text == ")") {
                at += 1;
                break;
            }
            let Some(parameter) = tokens.get(at).filter(|t| t.identifier) else {
                return malformed(
                    line,
                    "expected named macro parameter (variadic macros are unsupported)",
                );
            };
            if parameters.contains(&parameter.text) {
                return malformed(line, "duplicate macro parameter");
            }
            parameters.push(parameter.text.clone());
            at += 1;
            while tokens.get(at).is_some_and(|t| t.trivia) {
                at += 1;
            }
            if tokens.get(at).is_some_and(|t| t.text == ")") {
                at += 1;
                break;
            }
            if !tokens.get(at).is_some_and(|t| t.text == ",") {
                return malformed(line, "expected ',' or ')' after macro parameter");
            }
            at += 1;
            while tokens.get(at).is_some_and(|t| t.trivia) {
                at += 1;
            }
            if tokens.get(at).is_some_and(|t| t.text == ")") {
                return malformed(line, "trailing comma in macro parameter list");
            }
        }
        Some(parameters)
    } else {
        None
    };
    let replacement = tokens[at..].to_vec();
    if replacement.iter().any(|t| t.text == "#") {
        return malformed(
            line,
            "macro stringification and token pasting are unsupported",
        );
    }
    macros.insert(
        name.text.clone(),
        Macro {
            parameters,
            replacement,
        },
    );
    Ok(())
}

fn expand(
    mut tokens: Vec<Token>,
    macros: &Macros,
    line: usize,
    depth: usize,
) -> Result<Vec<Token>, PreprocessError> {
    if depth > 128 {
        return malformed(line, "macro argument nesting limit exceeded");
    }
    let mut at = 0;
    let mut expansions = 0;
    while at < tokens.len() {
        let name = tokens[at].text.clone();
        let Some(definition) = macros
            .get(&name)
            .filter(|_| tokens[at].identifier && !tokens[at].hidden.contains(&name))
        else {
            at += 1;
            continue;
        };
        let mut end = at + 1;
        let mut arguments = Vec::new();
        if let Some(parameters) = &definition.parameters {
            while tokens.get(end).is_some_and(|t| t.trivia) {
                end += 1;
            }
            if !tokens.get(end).is_some_and(|t| t.text == "(") {
                at += 1;
                continue;
            }
            end += 1;
            let mut argument = Vec::new();
            let mut nesting = 0;
            loop {
                let Some(token) = tokens.get(end) else {
                    return malformed(line, "unterminated macro invocation");
                };
                if token.text == ")" && nesting == 0 {
                    if !arguments.is_empty()
                        || argument.iter().any(|t: &Token| !t.trivia)
                        || !parameters.is_empty()
                    {
                        arguments.push(argument);
                    }
                    end += 1;
                    break;
                } else if token.text == "," && nesting == 0 {
                    arguments.push(std::mem::take(&mut argument));
                } else {
                    if token.text == "(" {
                        nesting += 1;
                    }
                    if token.text == ")" {
                        nesting -= 1;
                    }
                    argument.push(token.clone());
                }
                end += 1;
            }
            if parameters.len() != arguments.len() {
                return malformed(
                    line,
                    &format!(
                        "macro '{name}' expects {} arguments, got {}",
                        parameters.len(),
                        arguments.len()
                    ),
                );
            }
            for argument in &mut arguments {
                *argument = expand(std::mem::take(argument), macros, line, depth + 1)?;
            }
        }
        let mut replacement = Vec::new();
        for token in &definition.replacement {
            if let Some(index) = definition
                .parameters
                .as_ref()
                .and_then(|p| p.iter().position(|p| token.identifier && p == &token.text))
            {
                replacement.extend(arguments[index].clone());
            } else {
                replacement.push(token.clone());
            }
        }
        let mut hidden = tokens[at].hidden.clone();
        hidden.insert(name);
        for token in &mut replacement {
            token.hidden.extend(hidden.iter().cloned());
        }
        replacement.insert(0, Token::new(" ", true, false));
        replacement.push(Token::new(" ", true, false));
        tokens.splice(at..end, replacement);
        expansions += 1;
        if expansions > 100_000 || tokens.len() > 1_000_000 {
            return malformed(line, "macro expansion limit exceeded");
        }
    }
    Ok(tokens)
}

fn handle_directive(
    text: &str,
    line: usize,
    macros: &mut Macros,
    stack: &mut Vec<Conditional>,
) -> Result<(), PreprocessError> {
    let (directive, args) = text
        .split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((text, ""));
    let parent_active = stack.last().is_none_or(|c| c.active);
    match directive {
        "define" if parent_active => define(args, line, macros)?,
        "define" => {}
        "undef" if parent_active => {
            validate_macro_name(args, line)?;
            macros.remove(args);
        }
        "undef" => {}
        "ifdef" | "ifndef" => {
            validate_macro_name(args, line)?;
            let condition = macros.contains_key(args) == (directive == "ifdef");
            stack.push(Conditional {
                line,
                parent_active,
                branch_taken: condition,
                active: parent_active && condition,
                saw_else: false,
            });
        }
        "if" => {
            let condition = parent_active && eval_condition(args, macros, line)?;
            stack.push(Conditional {
                line,
                parent_active,
                branch_taken: condition,
                active: condition,
                saw_else: false,
            });
        }
        "elif" => {
            let frame = stack
                .last_mut()
                .ok_or_else(|| PreprocessError::Unexpected {
                    line,
                    directive: directive.into(),
                })?;
            if frame.saw_else {
                return Err(PreprocessError::ElifAfterElse { line });
            }
            let condition =
                frame.parent_active && !frame.branch_taken && eval_condition(args, macros, line)?;
            frame.active = condition;
            frame.branch_taken |= condition;
        }
        "else" => {
            if !args.is_empty() {
                return malformed(line, "#else does not take arguments");
            }
            let frame = stack
                .last_mut()
                .ok_or_else(|| PreprocessError::Unexpected {
                    line,
                    directive: directive.into(),
                })?;
            if frame.saw_else {
                return Err(PreprocessError::DuplicateElse { line });
            }
            frame.saw_else = true;
            frame.active = frame.parent_active && !frame.branch_taken;
            frame.branch_taken = true;
        }
        "endif" => {
            if !args.is_empty() {
                return malformed(line, "#endif does not take arguments");
            }
            stack.pop().ok_or_else(|| PreprocessError::Unexpected {
                line,
                directive: directive.into(),
            })?;
        }
        "" => return malformed(line, "empty directive"),
        _ if parent_active => return malformed(line, &format!("unsupported #{directive}")),
        _ => {}
    }
    Ok(())
}
fn malformed<T>(line: usize, message: &str) -> Result<T, PreprocessError> {
    Err(PreprocessError::Malformed {
        line,
        message: message.into(),
    })
}
fn eval_condition(input: &str, macros: &Macros, line: usize) -> Result<bool, PreprocessError> {
    let mut tokens = tokenize(input, &mut false, line)?;
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at].text != "defined" {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        while tokens.get(end).is_some_and(|t| t.trivia) {
            end += 1;
        }
        let parenthesized = tokens.get(end).is_some_and(|t| t.text == "(");
        if parenthesized {
            end += 1;
        }
        while tokens.get(end).is_some_and(|t| t.trivia) {
            end += 1;
        }
        let Some(name) = tokens.get(end).filter(|t| t.identifier) else {
            return malformed(line, "expected macro name after defined");
        };
        let present = macros.contains_key(&name.text);
        end += 1;
        while tokens.get(end).is_some_and(|t| t.trivia) {
            end += 1;
        }
        if parenthesized {
            if !tokens.get(end).is_some_and(|t| t.text == ")") {
                return malformed(line, "missing ')' after defined");
            }
            end += 1;
        }
        tokens.splice(
            at..end,
            [Token::new(if present { "1" } else { "0" }, false, false)],
        );
        at += 1;
    }
    let expanded = expand(tokens, macros, line, 0)?;
    constant_expr::evaluate(&render(&expanded), &|_| None, true)
        .map(|value| value != 0)
        .map_err(|message| PreprocessError::Malformed { line, message })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_independent_target_layouts() {
        let source="head\n#if defined(FOMT_US) || defined(FOMT_JP)\nboy\n#elif defined(MFOMT_US)\ngirl\n#else\nother\n#endif\ntail\n";
        let fomt = preprocess(source, &Options::default().define("FOMT_US").unwrap()).unwrap();
        let mfomt = preprocess(source, &Options::default().define("MFOMT_US").unwrap()).unwrap();
        assert!(fomt.contains("boy") && !fomt.contains("girl"));
        assert!(mfomt.contains("girl") && !mfomt.contains("boy"));
        assert_eq!(fomt.lines().count(), source.lines().count());
    }
    #[test]
    fn mary_c_guard_is_enabled_for_every_frontend_parse() {
        let output = preprocess(
            "#if defined(MARY_C)\nmary-only\n#else\nnative-only\n#endif\n",
            &Options::default(),
        )
        .unwrap();
        assert!(output.contains("mary-only") && !output.contains("native-only"));
    }
    #[test]
    fn nested_macros_aliases_literals_and_recursion() {
        let source="#define ADD(a,b) ((a)+(b))\n#define FN ADD\n#define SELF SELF\nFN(ADD(1,2),3) SELF \"ADD(1,2)\" /* ADD(1,2) */\n";
        let out = preprocess(source, &Options::default()).unwrap();
        assert!(out.contains("\"ADD(1,2)\" /* ADD(1,2) */"));
        let expr = out.lines().last().unwrap().split("SELF").next().unwrap();
        assert_eq!(constant_expr::evaluate(expr, &|_| None, false), Ok(6));
    }
    #[test]
    fn splicing_comments_and_inactive_expressions() {
        let source="#define MUL(a,b) \\\r\n ((a)*(b))\r\n/*\n#define BAD 1\n*/\n#if MUL(3,4) == 12 && !defined(BAD)\nyes\n#elif 1/0\nno\n#endif\n#if 0\n#if 1/0\n#endif\n#endif\n";
        let out = preprocess(source, &Options::default()).unwrap();
        assert!(out.contains("yes") && !out.contains("no"));
        assert_eq!(out.lines().count(), source.lines().count());
    }
    #[test]
    fn diagnoses_invalid_macros_and_unbalanced_conditionals() {
        for input in [
            "#define X(a,a) a\n",
            "#define X(a) #a\n",
            "#define X(a) a\nX(1,2)\n",
            "#define X(a) a\nX(\n",
            "#define X(...) 0\n",
        ] {
            assert!(preprocess(input, &Options::default()).is_err(), "{input}");
        }
        assert!(matches!(
            preprocess("#if defined(X)\n", &Options::default()),
            Err(PreprocessError::Unterminated { .. })
        ));
        assert!(matches!(
            preprocess("#endif\n", &Options::default()),
            Err(PreprocessError::Unexpected { .. })
        ));
    }

    #[test]
    fn expands_calls_across_lines_and_keeps_undef_and_token_boundaries() {
        let source = "#define F(a,b) ((a)+(b))\n#define X F\nX(\n 1,\n F(2,3))\n#undef X\nX(1,2)\n";
        let out = preprocess(source, &Options::default()).unwrap();
        let (expression, tail) = out.split_once("X(1,2)").unwrap();
        assert_eq!(constant_expr::evaluate(expression, &|_| None, false), Ok(6));
        assert_eq!(tail.trim(), "");
        assert!(preprocess("#if 1 < < 2\n#endif\n", &Options::default()).is_err());
        let cyclic = preprocess("#define X Y\n#define Y X\nX\n", &Options::default()).unwrap();
        assert_eq!(cyclic.trim(), "X");
    }
}
