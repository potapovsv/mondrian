/// A Java token; comments and whitespace are dropped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Token {
    Word(String),
    Text(String),
    Number(String),
    Symbol(char),
}

impl Token {
    pub fn is(&self, symbol: char) -> bool {
        *self == Self::Symbol(symbol)
    }

    pub fn is_word(&self, expected: &str) -> bool {
        self.word() == Some(expected)
    }

    pub fn word(&self) -> Option<&str> {
        match self {
            Self::Word(word) => Some(word),
            _ => None,
        }
    }
}

/// Splits Java source into tokens with their line numbers.
pub(crate) fn tokenize(source: &str) -> Vec<(Token, usize)> {
    let mut chars = source.chars().peekable();
    let mut line = 1;
    let mut tokens = Vec::new();
    while let Some(character) = chars.next() {
        let start = line;
        let token = match character {
            '\n' => {
                line += 1;
                continue;
            }
            character if character.is_whitespace() => continue,
            '/' if chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|next| *next != '\n') {
                    chars.next();
                }
                continue;
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = ' ';
                for next in chars.by_ref() {
                    line += usize::from(next == '\n');
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
                continue;
            }
            '"' | '\'' => {
                let mut text = String::new();
                while let Some(next) = chars.next() {
                    match next {
                        next if next == character => break,
                        '\\' => text.extend(unescape(&mut chars)),
                        next => text.push(next),
                    }
                }
                Token::Text(text)
            }
            character if character.is_ascii_digit() => {
                let mut number = String::from(character);
                while let Some(next) =
                    chars.next_if(|next| next.is_ascii_alphanumeric() || *next == '.')
                {
                    number.push(next);
                }
                Token::Number(number)
            }
            character if character.is_alphabetic() || matches!(character, '_' | '$') => {
                let mut word = String::from(character);
                while let Some(next) =
                    chars.next_if(|next| next.is_alphanumeric() || matches!(next, '_' | '$'))
                {
                    word.push(next);
                }
                Token::Word(word)
            }
            character => Token::Symbol(character),
        };
        tokens.push((token, start));
    }
    tokens
}

fn unescape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    Some(match chars.next()? {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'u' => {
            while chars.next_if_eq(&'u').is_some() {}
            let digits = chars.by_ref().take(4).collect::<String>();
            char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?
        }
        digit @ '0'..='7' => {
            let mut code = digit.to_digit(8)?;
            while let Some(next) = chars.next_if(|next| next.is_digit(8) && code < 32) {
                code = code * 8 + next.to_digit(8)?;
            }
            char::from_u32(code)?
        }
        other => other,
    })
}
