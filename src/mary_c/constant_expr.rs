//! Integer constant expressions shared by headers and preprocessor conditions.
//! Values use Mary's existing checked i64 constant domain, not host C widths.

pub(crate) fn evaluate(
    input: &str,
    lookup: &dyn Fn(&str) -> Option<i64>,
    undefined_is_zero: bool,
) -> Result<i64, String> {
    let mut parser = Parser {
        input,
        at: 0,
        lookup,
        undefined_is_zero,
        depth: 0,
    };
    let value = parser.expression(0, true)?;
    parser.space();
    if parser.at != input.len() {
        return Err(format!(
            "unexpected constant expression text '{}'",
            parser.rest()
        ));
    }
    Ok(value)
}

struct Parser<'a> {
    input: &'a str,
    at: usize,
    lookup: &'a dyn Fn(&str) -> Option<i64>,
    undefined_is_zero: bool,
    depth: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.input[self.at..]
    }
    fn space(&mut self) {
        while let Some(c) = self.rest().chars().next().filter(|c| c.is_whitespace()) {
            self.at += c.len_utf8();
        }
    }
    fn eat(&mut self, value: &str) -> bool {
        self.space();
        if self.rest().starts_with(value) {
            self.at += value.len();
            true
        } else {
            false
        }
    }
    fn expression(&mut self, minimum: u8, active: bool) -> Result<i64, String> {
        self.depth += 1;
        if self.depth > 256 {
            return Err("constant expression nesting limit exceeded".into());
        }
        let result = self.expression_inner(minimum, active);
        self.depth -= 1;
        result
    }
    fn expression_inner(&mut self, minimum: u8, active: bool) -> Result<i64, String> {
        self.space();
        let mut value = if self.eat("+") {
            self.expression(11, active)?
        } else if self.eat("-") {
            let rhs = self.expression(11, active)?;
            if active {
                rhs.checked_neg().ok_or("integer negation overflow")?
            } else {
                0
            }
        } else if self.eat("!") {
            i64::from(self.expression(11, active)? == 0)
        } else if self.eat("~") {
            !self.expression(11, active)?
        } else if self.eat("(") {
            let value = self.expression(0, active)?;
            if !self.eat(")") {
                return Err("missing ')' in constant expression".into());
            }
            value
        } else {
            self.atom()?
        };
        loop {
            self.space();
            let op = [
                "||", "&&", "==", "!=", "<=", ">=", "<<", ">>", "|", "^", "&", "<", ">", "+", "-",
                "*", "/", "%",
            ]
            .into_iter()
            .find(|op| self.rest().starts_with(op));
            let Some(op) = op else { break };
            let priority = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                _ => 10,
            };
            if priority < minimum {
                break;
            }
            self.at += op.len();
            let rhs_active = active && !(op == "&&" && value == 0 || op == "||" && value != 0);
            let rhs = self.expression(priority + 1, rhs_active)?;
            value = if active { apply(op, value, rhs)? } else { 0 };
        }
        if minimum == 0 && self.eat("?") {
            let yes = self.expression(0, active && value != 0)?;
            if !self.eat(":") {
                return Err("missing ':' in constant conditional".into());
            }
            let no = self.expression(0, active && value == 0)?;
            value = if value != 0 { yes } else { no };
        }
        Ok(value)
    }
    fn atom(&mut self) -> Result<i64, String> {
        self.space();
        let start = self.at;
        if self.rest().starts_with('\'') {
            return self.character();
        }
        while self
            .rest()
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.at += 1;
        }
        let token = &self.input[start..self.at];
        if token.is_empty() {
            return Err("expected integer or constant name".into());
        }
        if token.as_bytes()[0].is_ascii_digit() {
            let digits = token.trim_end_matches(['u', 'U', 'l', 'L']);
            let suffix = &token[digits.len()..];
            if !matches!(
                suffix.to_ascii_lowercase().as_str(),
                "" | "u" | "l" | "ul" | "lu" | "ll" | "ull" | "llu"
            ) {
                return Err(format!("invalid integer suffix '{suffix}'"));
            }
            let (radix, digits) = if let Some(s) = digits
                .strip_prefix("0x")
                .or_else(|| digits.strip_prefix("0X"))
            {
                (16, s)
            } else if let Some(s) = digits
                .strip_prefix("0b")
                .or_else(|| digits.strip_prefix("0B"))
            {
                (2, s)
            } else if digits.len() > 1 && digits.starts_with('0') {
                (8, &digits[1..])
            } else {
                (10, digits)
            };
            return i64::from_str_radix(digits, radix)
                .map_err(|_| format!("invalid or overflowing integer '{token}'"));
        }
        (self.lookup)(token)
            .or_else(|| self.undefined_is_zero.then_some(0))
            .ok_or_else(|| format!("unknown constant '{token}'"))
    }
    fn character(&mut self) -> Result<i64, String> {
        self.at += 1;
        let c = self
            .rest()
            .chars()
            .next()
            .ok_or("unterminated character constant")?;
        self.at += c.len_utf8();
        let value = if c == '\\' {
            let escape = self
                .rest()
                .chars()
                .next()
                .ok_or("unterminated character escape")?;
            self.at += escape.len_utf8();
            match escape {
                'n' => 10,
                'r' => 13,
                't' => 9,
                'a' => 7,
                'b' => 8,
                'f' => 12,
                'v' => 11,
                '\\' => 92,
                '\'' => 39,
                '"' => 34,
                '?' => 63,
                'x' => {
                    let start = self.at;
                    while self.rest().starts_with(|c: char| c.is_ascii_hexdigit()) {
                        self.at += 1;
                    }
                    i64::from_str_radix(&self.input[start..self.at], 16)
                        .map_err(|_| "invalid hexadecimal character escape")?
                }
                '0'..='7' => {
                    let start = self.at - 1;
                    for _ in 0..2 {
                        if self.rest().starts_with(|c: char| ('0'..='7').contains(&c)) {
                            self.at += 1;
                        } else {
                            break;
                        }
                    }
                    i64::from_str_radix(&self.input[start..self.at], 8)
                        .map_err(|_| "invalid octal character escape")?
                }
                _ => return Err(format!("unsupported character escape '\\{escape}'")),
            }
        } else if c.is_ascii() && c != '\'' {
            c as i64
        } else {
            return Err("expected one ASCII character".into());
        };
        if !self.rest().starts_with('\'') {
            return Err("multi-character or unterminated character constant".into());
        }
        self.at += 1;
        if value > 255 {
            return Err("character escape exceeds one byte".into());
        }
        Ok(value)
    }
}

pub(crate) fn apply(op: &str, lhs: i64, rhs: i64) -> Result<i64, String> {
    let result = match op {
        "+" => lhs.checked_add(rhs),
        "-" => lhs.checked_sub(rhs),
        "*" => lhs.checked_mul(rhs),
        "/" => lhs.checked_div(rhs),
        "%" => lhs.checked_rem(rhs),
        "<<" if (0..64).contains(&rhs) => i64::try_from((lhs as i128) << rhs).ok(),
        ">>" if (0..64).contains(&rhs) => Some(lhs >> rhs),
        "|" => Some(lhs | rhs),
        "&" => Some(lhs & rhs),
        "^" => Some(lhs ^ rhs),
        "||" => Some(i64::from(lhs != 0 || rhs != 0)),
        "&&" => Some(i64::from(lhs != 0 && rhs != 0)),
        "==" => Some(i64::from(lhs == rhs)),
        "!=" => Some(i64::from(lhs != rhs)),
        "<" => Some(i64::from(lhs < rhs)),
        ">" => Some(i64::from(lhs > rhs)),
        "<=" => Some(i64::from(lhs <= rhs)),
        ">=" => Some(i64::from(lhs >= rhs)),
        _ => None,
    };
    result.ok_or_else(|| format!("invalid or overflowing integer operation: {lhs} {op} {rhs}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn precedence_and_checked_integer_operations() {
        let eval = |s| evaluate(s, &|name| (name == "BASE").then_some(3), false);
        assert_eq!(eval("BASE * 30 + (25 - 1)"), Ok(114));
        assert_eq!(eval("2 | 15 << 2"), Ok(62));
        assert_eq!(eval("0x10UL + 010 + 0b10 + '\\n'"), Ok(36));
        assert_eq!(eval("1 | 2 & 4 ^ 8"), Ok(9));
        assert_eq!(eval("0 && (1 / 0)"), Ok(0));
        assert_eq!(eval("1 ? 4 : 1 / 0"), Ok(4));
        for input in [
            "1/0",
            "1 << 64",
            "9223372036854775807+1",
            "UNKNOWN",
            "1 trailing",
            "1+",
            "'ab'",
        ] {
            assert!(eval(input).is_err(), "{input}");
        }
    }
}
