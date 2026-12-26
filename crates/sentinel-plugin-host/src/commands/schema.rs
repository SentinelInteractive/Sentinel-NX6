//! Typed command metadata and a bounded, positional text grammar.
//!
//! Requests cannot start with whitespace. A quoted token must occupy a whole
//! argument; quotes cannot be joined to unquoted text. Backslashes are literal
//! outside quotes, and only escaped quotes and backslashes are decoded inside.

use std::mem::size_of;
use std::ops::Range;

const MAX_NAME_BYTES: usize = 64;
const MAX_TAIL_BYTES: usize = 4096;
const MAX_OUTPUT_BYTES: usize = 4096;
const MAX_REQUEST_BYTES: usize = MAX_NAME_BYTES + 1 + MAX_TAIL_BYTES;
const MAX_ARGUMENTS: usize = 16;
const MAX_METADATA_BYTES: usize = 64 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 512;
const MAX_SUMMARY_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    String(String),
    Bool(bool),
    I64(i64),
    U64(u64),
    Enum(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgType {
    String { max_bytes: usize },
    Bool,
    I64 { min: i64, max: i64 },
    U64 { min: u64, max: u64 },
    Enum { values: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgumentSpec {
    pub name: String,
    pub kind: ArgType,
    pub required: bool,
    pub default: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Unknown,
    Text,
    Binary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputSpec {
    pub kind: OutputKind,
    pub fixed_len: Option<usize>,
}

impl Default for OutputSpec {
    fn default() -> Self {
        Self {
            kind: OutputKind::Binary,
            fixed_len: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionPolicy {
    pub concurrent: bool,
    pub requires_non_vm: bool,
    /// Explicit opt-in for execution from the text console. The registrant
    /// declares that the handler may be run through the scoped text path and
    /// that its output conforms to the declared text kind. This is a
    /// declaration of intent, not a sandbox: the host still enforces the
    /// parser, argument validation, output bounds, and UTF-8 text checks,
    /// but handler code remains trusted plugin code and the declaration does
    /// not prove the handler is free of side effects. Defaults to `false`;
    /// typed text output alone never implies this opt-in.
    pub console_safe_text: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: String,
    pub summary: String,
    pub args: Vec<ArgumentSpec>,
    pub output: OutputSpec,
    pub policy: ExecutionPolicy,
    pub examples: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub message: String,
    pub argument: Option<String>,
    pub span: Option<Range<usize>>,
}

impl ValidationError {
    fn new(message: &str, argument: Option<&str>, span: Option<Range<usize>>) -> Self {
        let argument = argument.map(|name| bounded_copy(name, MAX_NAME_BYTES));
        let remaining = MAX_DIAGNOSTIC_BYTES - argument.as_ref().map_or(0, String::len);
        Self {
            message: bounded_copy(message, remaining),
            argument,
            span,
        }
    }
}

impl CommandSpec {
    pub fn new(name: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            summary: summary.into(),
            args: Vec::new(),
            output: OutputSpec::default(),
            policy: ExecutionPolicy::default(),
            examples: Vec::new(),
        }
    }

    /// Whether this registration may execute through the scoped text
    /// console path. Requires declared text output plus the explicit
    /// `policy.console_safe_text` opt-in; declaring text output alone is
    /// not sufficient. The one backward-compatible exception preserves the
    /// previously admitted shape exactly: a zero-argument typed
    /// `sentinel_ping` with text output remains admitted without the opt-in,
    /// so existing fixtures keep working unchanged. Any other name or
    /// argument shape needs the opt-in. Handler kind is not part of the
    /// schema: the registry and console service additionally require a
    /// non-legacy typed handler, so a legacy adapter never qualifies even
    /// if its copied spec carries the opt-in.
    pub fn allows_console_text_execution(&self) -> bool {
        self.output.kind == OutputKind::Text
            && (self.policy.console_safe_text
                || (self.name == "sentinel_ping" && self.args.is_empty()))
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.args.len() > MAX_ARGUMENTS {
            return Err(ValidationError::new(
                "at most 16 arguments are allowed",
                None,
                None,
            ));
        }
        if self.metadata_bytes() > MAX_METADATA_BYTES {
            return Err(ValidationError::new(
                "command metadata exceeds 65536 bytes",
                None,
                None,
            ));
        }
        if !valid_name(&self.name) {
            return Err(ValidationError::new(
                "command name must be 1..=64 ASCII letters, digits, underscores, dots or hyphens",
                None,
                None,
            ));
        }
        if self.summary.len() > MAX_SUMMARY_BYTES {
            return Err(ValidationError::new(
                "command summary exceeds 1024 bytes",
                None,
                None,
            ));
        }
        if self.output.kind == OutputKind::Unknown {
            return Err(ValidationError::new(
                "typed commands must declare an output kind",
                None,
                None,
            ));
        }
        if self
            .output
            .fixed_len
            .is_some_and(|len| len > MAX_OUTPUT_BYTES)
        {
            return Err(ValidationError::new(
                "fixed output exceeds 4096 bytes",
                None,
                None,
            ));
        }

        let mut optional_seen = false;
        let mut optional_without_default_seen = false;
        for (index, arg) in self.args.iter().enumerate() {
            let error = |message: &str| ValidationError::new(message, Some(&arg.name), None);
            if !valid_name(&arg.name) {
                return Err(error(
                    "argument name must be 1..=64 ASCII letters, digits, underscores, dots or hyphens",
                ));
            }
            if self.args[..index]
                .iter()
                .any(|previous| previous.name == arg.name)
            {
                return Err(error("duplicate argument name"));
            }
            if arg.required {
                if optional_seen {
                    return Err(error("required arguments must precede optional arguments"));
                }
                if arg.default.is_some() {
                    return Err(error("a required argument cannot have a default"));
                }
            } else {
                optional_seen = true;
                if arg.default.is_some() && optional_without_default_seen {
                    return Err(error(
                        "a default cannot follow an optional argument without a default",
                    ));
                }
                optional_without_default_seen |= arg.default.is_none();
            }
            match &arg.kind {
                ArgType::String { max_bytes } if *max_bytes > MAX_TAIL_BYTES => {
                    return Err(error("string byte limit exceeds 4096"));
                }
                ArgType::I64 { min, max } if min > max => {
                    return Err(error("signed integer range is reversed"));
                }
                ArgType::U64 { min, max } if min > max => {
                    return Err(error("unsigned integer range is reversed"));
                }
                ArgType::Enum { values } => {
                    if values.is_empty() {
                        return Err(error("an enum must declare at least one value"));
                    }
                    for (value_index, value) in values.iter().enumerate() {
                        if value.len() > MAX_TAIL_BYTES || contains_control(value) {
                            return Err(error(
                                "enum values must be control-free strings of at most 4096 bytes",
                            ));
                        }
                        if values[..value_index].contains(value) {
                            return Err(error("duplicate enum value"));
                        }
                    }
                }
                _ => {}
            }
            if let Some(default) = &arg.default {
                validate_value(arg, default, None)?;
            }
        }
        Ok(())
    }

    /// Counts copied string contents and inline/vector records, not spare capacity.
    /// Saturation makes an oversized schema fail closed instead of wrapping.
    pub fn metadata_bytes(&self) -> usize {
        let mut total = size_of::<Self>()
            .saturating_add(self.name.len())
            .saturating_add(self.summary.len())
            .saturating_add(self.args.len().saturating_mul(size_of::<ArgumentSpec>()))
            .saturating_add(self.examples.len().saturating_mul(size_of::<String>()));
        for arg in &self.args {
            total = total.saturating_add(arg.name.len());
            if let ArgType::Enum { values } = &arg.kind {
                total = total.saturating_add(values.len().saturating_mul(size_of::<String>()));
                for value in values {
                    total = total.saturating_add(value.len());
                }
            }
            if let Some(Value::String(value) | Value::Enum(value)) = &arg.default {
                total = total.saturating_add(value.len());
            }
        }
        for example in &self.examples {
            total = total.saturating_add(example.len());
        }
        total
    }

    pub fn usage(&self) -> String {
        if self.validate().is_err() {
            return "invalid command schema".to_owned();
        }
        let mut usage = self.name.clone();
        for arg in &self.args {
            usage.push(' ');
            usage.push(if arg.required { '<' } else { '[' });
            usage.push_str(&arg.name);
            usage.push(':');
            append_type(&mut usage, &arg.kind);
            if let Some(default) = &arg.default {
                usage.push('=');
                append_value(&mut usage, default);
            }
            usage.push(if arg.required { '>' } else { ']' });
        }
        usage
    }

    pub fn validate_values(&self, values: &[Value]) -> Result<Vec<Value>, ValidationError> {
        if values.len() > MAX_ARGUMENTS || values.len() > self.args.len() {
            return Err(ValidationError::new("too many arguments", None, None));
        }
        let mut supplied_text_bytes = 0usize;
        for (index, value) in values.iter().enumerate() {
            if let Value::String(text) | Value::Enum(text) = value {
                supplied_text_bytes = supplied_text_bytes.saturating_add(text.len());
                if supplied_text_bytes > MAX_TAIL_BYTES {
                    return Err(ValidationError::new(
                        "supplied string and enum values exceed 4096 bytes in total",
                        self.args.get(index).map(|arg| arg.name.as_str()),
                        None,
                    ));
                }
            }
        }
        self.validate()?;
        for (arg, value) in self.args.iter().zip(values) {
            validate_value(arg, value, None)?;
        }
        self.fill_defaults(values.to_vec(), None)
    }

    pub fn parse_args(
        &self,
        tail: &[u8],
        span_offset: usize,
    ) -> Result<Vec<Value>, ValidationError> {
        if tail.len() > MAX_TAIL_BYTES {
            return Err(ValidationError::new(
                "argument tail exceeds 4096 bytes",
                None,
                absolute_span(span_offset, 0..tail.len()),
            ));
        }
        let end = span_offset.checked_add(tail.len()).ok_or_else(|| {
            ValidationError::new("input span exceeds the addressable range", None, None)
        })?;
        let text = std::str::from_utf8(tail).map_err(|error| {
            ValidationError::new(
                "arguments must be valid UTF-8",
                None,
                absolute_span(span_offset, utf8_error_span(error, tail.len())),
            )
        })?;
        self.validate()?;

        let mut cursor = 0;
        let mut values = Vec::new();
        loop {
            let arg = self.args.get(values.len());
            let Some(token) = next_token(
                text,
                &mut cursor,
                span_offset,
                arg.map(|arg| arg.name.as_str()),
            )?
            else {
                break;
            };
            let Some(arg) = arg else {
                return Err(ValidationError::new(
                    "too many arguments",
                    None,
                    Some(token.span),
                ));
            };
            values.push(parse_value(arg, token)?);
        }
        self.fill_defaults(values, Some(end..end))
    }

    fn fill_defaults(
        &self,
        mut values: Vec<Value>,
        missing_span: Option<Range<usize>>,
    ) -> Result<Vec<Value>, ValidationError> {
        for arg in &self.args[values.len()..] {
            if arg.required {
                return Err(ValidationError::new(
                    "required argument is missing",
                    Some(&arg.name),
                    missing_span,
                ));
            }
            if let Some(default) = &arg.default {
                values.push(default.clone());
            } else {
                break;
            }
        }
        Ok(values)
    }
}

/// Splits after exactly one space/tab, leaving all subsequent tail bytes intact.
/// Leading whitespace and quoted tabs are rejected, including for raw line adapters.
pub fn split_request(request: &[u8]) -> Result<(&str, &[u8], usize), ValidationError> {
    if request.len() > MAX_REQUEST_BYTES {
        return Err(ValidationError::new(
            "request exceeds 4161 bytes",
            None,
            None,
        ));
    }
    let text = std::str::from_utf8(request).map_err(|error| {
        ValidationError::new(
            "request must be valid UTF-8",
            None,
            Some(utf8_error_span(error, request.len())),
        )
    })?;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if ch.is_control() && (ch != '\t' || quoted) {
            return Err(ValidationError::new(
                "request contains a forbidden control character",
                None,
                Some(index..index + ch.len_utf8()),
            ));
        }
        if quoted && escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ => {}
        }
    }
    let name_end = request
        .iter()
        .position(|byte| is_separator(*byte))
        .unwrap_or(request.len());
    let name = &text[..name_end];
    if !valid_name(name) {
        return Err(ValidationError::new(
            "request must start with a 1..=64 byte ASCII command name",
            None,
            Some(0..name_end),
        ));
    }
    let tail_start = if name_end < request.len() {
        name_end + 1
    } else {
        name_end
    };
    let tail = &request[tail_start..];
    if tail.len() > MAX_TAIL_BYTES {
        return Err(ValidationError::new(
            "argument tail exceeds 4096 bytes",
            None,
            Some(tail_start..request.len()),
        ));
    }
    Ok((name, tail, tail_start))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn bounded_copy(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn contains_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

fn is_separator(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn absolute_span(offset: usize, span: Range<usize>) -> Option<Range<usize>> {
    Some(offset.checked_add(span.start)?..offset.checked_add(span.end)?)
}

fn utf8_error_span(error: std::str::Utf8Error, len: usize) -> Range<usize> {
    let start = error.valid_up_to();
    start..error.error_len().map_or(len, |width| start + width)
}

struct Token {
    text: String,
    span: Range<usize>,
}

fn next_token(
    text: &str,
    cursor: &mut usize,
    offset: usize,
    argument: Option<&str>,
) -> Result<Option<Token>, ValidationError> {
    let bytes = text.as_bytes();
    while *cursor < bytes.len() && is_separator(bytes[*cursor]) {
        *cursor += 1;
    }
    if *cursor == bytes.len() {
        return Ok(None);
    }
    let start = *cursor;
    let error = |message: &str, end: usize| {
        ValidationError::new(message, argument, Some(offset + start..offset + end))
    };
    let decoded = if bytes[start] == b'"' {
        *cursor += 1;
        let mut chunk_start = *cursor;
        let mut decoded = String::new();
        loop {
            if *cursor == bytes.len() {
                return Err(error("quoted argument is not closed", *cursor));
            }
            match bytes[*cursor] {
                b'"' => {
                    decoded.push_str(&text[chunk_start..*cursor]);
                    *cursor += 1;
                    if *cursor < bytes.len() && !is_separator(bytes[*cursor]) {
                        while *cursor < bytes.len() && !is_separator(bytes[*cursor]) {
                            *cursor += 1;
                        }
                        return Err(error(
                            "quoted and unquoted fragments cannot be joined",
                            *cursor,
                        ));
                    }
                    break decoded;
                }
                b'\\' => {
                    decoded.push_str(&text[chunk_start..*cursor]);
                    if *cursor + 1 == bytes.len() {
                        return Err(error("quoted argument ends with an escape", bytes.len()));
                    }
                    match bytes[*cursor + 1] {
                        b'"' => decoded.push('"'),
                        b'\\' => decoded.push('\\'),
                        _ => {
                            return Err(error(
                                "only escaped quotes and backslashes are allowed",
                                *cursor + 2,
                            ));
                        }
                    }
                    *cursor += 2;
                    chunk_start = *cursor;
                }
                _ => *cursor += 1,
            }
        }
    } else {
        while *cursor < bytes.len() && !is_separator(bytes[*cursor]) {
            *cursor += 1;
        }
        let raw = &text[start..*cursor];
        if raw.as_bytes().contains(&b'"') {
            return Err(error("quotes must surround a whole argument", *cursor));
        }
        raw.to_owned()
    };
    if contains_control(&decoded) {
        return Err(error(
            "argument contains a forbidden control character",
            *cursor,
        ));
    }
    Ok(Some(Token {
        text: decoded,
        span: offset + start..offset + *cursor,
    }))
}

fn parse_value(arg: &ArgumentSpec, token: Token) -> Result<Value, ValidationError> {
    let error =
        |message: &str| ValidationError::new(message, Some(&arg.name), Some(token.span.clone()));
    let value = match &arg.kind {
        ArgType::String { .. } => Value::String(token.text),
        ArgType::Bool => match token.text.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err(error("expected true or false")),
        },
        ArgType::I64 { .. } => {
            let digits = token.text.strip_prefix('-').unwrap_or(&token.text);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(error("expected a decimal i64 with an optional minus sign"));
            }
            Value::I64(
                token
                    .text
                    .parse()
                    .map_err(|_| error("decimal integer overflows i64"))?,
            )
        }
        ArgType::U64 { .. } => {
            if token.text.is_empty() || !token.text.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(error("expected a decimal u64 without a sign"));
            }
            Value::U64(
                token
                    .text
                    .parse()
                    .map_err(|_| error("decimal integer overflows u64"))?,
            )
        }
        ArgType::Enum { .. } => Value::Enum(token.text),
    };
    validate_value(arg, &value, Some(token.span))?;
    Ok(value)
}

fn validate_value(
    arg: &ArgumentSpec,
    value: &Value,
    span: Option<Range<usize>>,
) -> Result<(), ValidationError> {
    let error = |message: &str| ValidationError::new(message, Some(&arg.name), span.clone());
    match (&arg.kind, value) {
        (ArgType::String { max_bytes }, Value::String(text)) => {
            if text.len() > *max_bytes {
                return Err(error(&format!("string exceeds the {max_bytes} byte limit")));
            }
            if contains_control(text) {
                return Err(error("string contains a forbidden control character"));
            }
        }
        (ArgType::Bool, Value::Bool(_)) => {}
        (ArgType::I64 { min, max }, Value::I64(number)) => {
            if number < min || number > max {
                return Err(error(&format!("expected i64 in {min}..={max}")));
            }
        }
        (ArgType::U64 { min, max }, Value::U64(number)) => {
            if number < min || number > max {
                return Err(error(&format!("expected u64 in {min}..={max}")));
            }
        }
        (ArgType::Enum { values }, Value::Enum(text)) => {
            if !values.contains(text) {
                return Err(error("expected one of the declared enum values"));
            }
        }
        (ArgType::String { .. }, _) => return Err(error("expected a string value")),
        (ArgType::Bool, _) => return Err(error("expected a boolean value")),
        (ArgType::I64 { .. }, _) => return Err(error("expected an i64 value")),
        (ArgType::U64 { .. }, _) => return Err(error("expected a u64 value")),
        (ArgType::Enum { .. }, _) => return Err(error("expected an enum value")),
    }
    Ok(())
}

fn append_type(output: &mut String, kind: &ArgType) {
    match kind {
        ArgType::String { max_bytes } => output.push_str(&format!("string(max_bytes={max_bytes})")),
        ArgType::Bool => output.push_str("bool"),
        ArgType::I64 { min, max } => output.push_str(&format!("i64({min}..={max})")),
        ArgType::U64 { min, max } => output.push_str(&format!("u64({min}..={max})")),
        ArgType::Enum { values } => {
            output.push_str("enum{");
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                output.push_str(&format!("{value:?}"));
            }
            output.push('}');
        }
    }
}

fn append_value(output: &mut String, value: &Value) {
    match value {
        Value::String(text) | Value::Enum(text) => output.push_str(&format!("{text:?}")),
        Value::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        Value::I64(value) => output.push_str(&value.to_string()),
        Value::U64(value) => output.push_str(&value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argument(name: &str, kind: ArgType) -> ArgumentSpec {
        ArgumentSpec {
            name: name.to_owned(),
            kind,
            required: true,
            default: None,
        }
    }

    fn command(kind: ArgType) -> CommandSpec {
        let mut spec = CommandSpec::new("test", "Test command");
        spec.args.push(argument("value", kind));
        spec
    }

    fn string_command(max_bytes: usize) -> CommandSpec {
        command(ArgType::String { max_bytes })
    }

    #[test]
    fn new_command_has_dynamic_binary_output_and_serial_policy() {
        let spec = CommandSpec::new("test", "Test command");
        assert_eq!(
            spec.output,
            OutputSpec {
                kind: OutputKind::Binary,
                fixed_len: None
            }
        );
        assert_eq!(
            spec.policy,
            ExecutionPolicy {
                concurrent: false,
                requires_non_vm: false,
                console_safe_text: false
            }
        );
        assert!(!spec.allows_console_text_execution());
        assert_eq!(spec.validate(), Ok(()));
        assert_eq!(spec.parse_args(b"", 4), Ok(vec![]));
    }

    #[test]
    fn console_text_execution_needs_opt_in_except_legacy_zero_argument_ping() {
        let mut spec = CommandSpec::new("test", "Test command");
        spec.output.kind = OutputKind::Text;
        assert!(!spec.allows_console_text_execution());

        spec.policy.console_safe_text = true;
        assert!(spec.allows_console_text_execution());

        // Previously admitted shape only: zero-argument text sentinel_ping.
        let mut ping = CommandSpec::new("sentinel_ping", "Ping.");
        ping.output.kind = OutputKind::Text;
        assert!(ping.allows_console_text_execution());
        ping.args.push(argument("flag", ArgType::Bool));
        assert!(!ping.allows_console_text_execution());
        ping.policy.console_safe_text = true;
        assert!(ping.allows_console_text_execution());

        // The opt-in cannot admit non-text output.
        let mut blob = CommandSpec::new("blob", "Blob.");
        blob.policy.console_safe_text = true;
        assert!(!blob.allows_console_text_execution());
    }

    #[test]
    fn split_preserves_raw_tail_and_offset_after_one_separator() {
        let request = b"test\t  \"hello world\"\tfalse";
        let (name, tail, offset) = split_request(request).unwrap();
        assert_eq!(name, "test");
        assert_eq!(tail, b"  \"hello world\"\tfalse");
        assert_eq!(offset, 5);
        assert_eq!(tail.as_ptr(), request[offset..].as_ptr());
        assert_eq!(split_request(b"test"), Ok(("test", &b""[..], 4)));
        assert_eq!(split_request(b"test "), Ok(("test", &b""[..], 5)));
    }

    #[test]
    fn leading_whitespace_empty_and_invalid_command_names_are_rejected() {
        for request in [
            &b""[..],
            b" test",
            b"\ttest",
            b"test/name",
            b"test;other",
            "tést".as_bytes(),
        ] {
            assert!(split_request(request).is_err(), "request: {request:?}");
        }
        assert!(split_request(b"a-Z_9.name").is_ok());
    }

    #[test]
    fn request_name_tail_and_complete_byte_limits_are_inclusive() {
        let name = "a".repeat(MAX_NAME_BYTES);
        let request = format!("{name} {}", "x".repeat(MAX_TAIL_BYTES));
        assert_eq!(request.len(), MAX_REQUEST_BYTES);
        assert_eq!(
            split_request(request.as_bytes()).unwrap().1.len(),
            MAX_TAIL_BYTES
        );
        assert!(split_request(format!("{request}x").as_bytes()).is_err());
        assert!(split_request("a".repeat(MAX_NAME_BYTES + 1).as_bytes()).is_err());
        let short_name_long_tail = format!("a {}", "x".repeat(MAX_TAIL_BYTES + 1));
        assert!(short_name_long_tail.len() < MAX_REQUEST_BYTES);
        assert!(split_request(short_name_long_tail.as_bytes()).is_err());
        assert!(
            string_command(MAX_TAIL_BYTES)
                .parse_args(&vec![b'x'; MAX_TAIL_BYTES + 1], 0)
                .is_err()
        );
        assert!(
            split_request(&vec![0xff; MAX_REQUEST_BYTES + 1])
                .unwrap_err()
                .message
                .contains("4161")
        );
    }

    #[test]
    fn booleans_are_exact_and_never_coerced() {
        let spec = command(ArgType::Bool);
        assert_eq!(spec.parse_args(b"true", 0), Ok(vec![Value::Bool(true)]));
        assert_eq!(
            spec.parse_args(b"\"false\"", 0),
            Ok(vec![Value::Bool(false)])
        );
        for text in ["True", "FALSE", "1", "0", "yes", "\"\""] {
            assert!(spec.parse_args(text.as_bytes(), 0).is_err());
        }
        assert!(
            spec.validate_values(&[Value::String("true".into())])
                .is_err()
        );
    }

    #[test]
    fn signed_integer_boundaries_and_decimal_grammar() {
        let spec = command(ArgType::I64 {
            min: i64::MIN,
            max: i64::MAX,
        });
        for value in [i64::MIN, -1, 0, i64::MAX] {
            assert_eq!(
                spec.parse_args(value.to_string().as_bytes(), 0),
                Ok(vec![Value::I64(value)])
            );
        }
        assert_eq!(spec.parse_args(b"-000", 0), Ok(vec![Value::I64(0)]));
        for text in [
            "9223372036854775808",
            "-9223372036854775809",
            "+1",
            "0x10",
            "1.0",
            "1e2",
            "-",
            "--1",
            "\" 1\"",
            "１",
        ] {
            assert!(
                spec.parse_args(text.as_bytes(), 0).is_err(),
                "integer: {text}"
            );
        }
    }

    #[test]
    fn unsigned_integer_boundaries_and_decimal_grammar() {
        let spec = command(ArgType::U64 {
            min: 0,
            max: u64::MAX,
        });
        for value in [0, 1, u64::MAX] {
            assert_eq!(
                spec.parse_args(value.to_string().as_bytes(), 0),
                Ok(vec![Value::U64(value)])
            );
        }
        assert_eq!(spec.parse_args(b"00042", 0), Ok(vec![Value::U64(42)]));
        for text in [
            "18446744073709551616",
            "-1",
            "-0",
            "+1",
            "0xff",
            "1.5",
            "1e3",
            "\"\"",
        ] {
            assert!(
                spec.parse_args(text.as_bytes(), 0).is_err(),
                "integer: {text}"
            );
        }
    }

    #[test]
    fn declared_integer_ranges_are_inclusive_for_both_request_forms() {
        let signed = command(ArgType::I64 { min: -2, max: 3 });
        let unsigned = command(ArgType::U64 { min: 2, max: 3 });
        for value in [-2, 3] {
            assert!(signed.validate_values(&[Value::I64(value)]).is_ok());
            assert!(signed.parse_args(value.to_string().as_bytes(), 0).is_ok());
        }
        for value in [-3, 4] {
            assert!(signed.validate_values(&[Value::I64(value)]).is_err());
            assert!(signed.parse_args(value.to_string().as_bytes(), 0).is_err());
        }
        for value in [2, 3] {
            assert!(unsigned.validate_values(&[Value::U64(value)]).is_ok());
        }
        for value in [1, 4] {
            assert!(unsigned.validate_values(&[Value::U64(value)]).is_err());
            assert!(
                unsigned
                    .parse_args(value.to_string().as_bytes(), 0)
                    .is_err()
            );
        }
    }

    #[test]
    fn quoted_strings_preserve_empty_utf8_spaces_and_supported_escapes() {
        let spec = string_command(64);
        for (text, expected) in [
            ("\"\"", ""),
            ("\"hé 🦀\"", "hé 🦀"),
            (r#""a\"b\\c""#, "a\"b\\c"),
            (r"path\file", r"path\file"),
            ("\t  \" two spaces \" \t", " two spaces "),
        ] {
            assert_eq!(
                spec.parse_args(text.as_bytes(), 0),
                Ok(vec![Value::String(expected.to_owned())])
            );
        }
    }

    #[test]
    fn string_limits_count_decoded_utf8_bytes() {
        let spec = string_command(2);
        assert_eq!(
            spec.parse_args("\"é\"".as_bytes(), 0),
            Ok(vec![Value::String("é".into())])
        );
        assert!(spec.parse_args("\"éa\"".as_bytes(), 0).is_err());
        assert!(spec.validate_values(&[Value::String("éa".into())]).is_err());
        assert_eq!(
            string_command(0).parse_args(b"\"\"", 0),
            Ok(vec![Value::String(String::new())])
        );
        assert!(string_command(0).parse_args(b"a", 0).is_err());
        assert_eq!(
            string_command(1).parse_args(br#""\\""#, 0),
            Ok(vec![Value::String("\\".into())])
        );
    }

    #[test]
    fn enum_values_are_exact_and_typed() {
        let spec = command(ArgType::Enum {
            values: vec!["fast".into(), "two words".into(), "".into()],
        });
        assert_eq!(
            spec.parse_args(b"fast", 0),
            Ok(vec![Value::Enum("fast".into())])
        );
        assert_eq!(
            spec.parse_args(b"\"two words\"", 0),
            Ok(vec![Value::Enum("two words".into())])
        );
        assert_eq!(
            spec.parse_args(b"\"\"", 0),
            Ok(vec![Value::Enum(String::new())])
        );
        assert!(spec.parse_args(b"FAST", 0).is_err());
        assert!(
            spec.validate_values(&[Value::String("fast".into())])
                .is_err()
        );
    }

    #[test]
    fn defaults_fill_only_explicit_defaulted_positions() {
        let mut spec = command(ArgType::Bool);
        spec.args.push(ArgumentSpec {
            name: "count".into(),
            kind: ArgType::U64 { min: 1, max: 4 },
            required: false,
            default: Some(Value::U64(2)),
        });
        spec.args.push(ArgumentSpec {
            name: "label".into(),
            kind: ArgType::String { max_bytes: 8 },
            required: false,
            default: None,
        });
        assert_eq!(
            spec.validate_values(&[Value::Bool(true)]),
            Ok(vec![Value::Bool(true), Value::U64(2)])
        );
        assert_eq!(
            spec.parse_args(b"true", 0),
            Ok(vec![Value::Bool(true), Value::U64(2)])
        );
        assert_eq!(
            spec.parse_args(b"false 3", 0),
            Ok(vec![Value::Bool(false), Value::U64(3)])
        );
        assert_eq!(
            spec.parse_args(b"true 4 \"\"", 0),
            Ok(vec![
                Value::Bool(true),
                Value::U64(4),
                Value::String(String::new())
            ])
        );
    }

    #[test]
    fn trailing_optional_arguments_without_defaults_remain_absent() {
        let mut spec = command(ArgType::Bool);
        spec.args[0].required = false;
        spec.args.push(ArgumentSpec {
            name: "other".into(),
            kind: ArgType::Bool,
            required: false,
            default: None,
        });
        assert_eq!(spec.parse_args(b" \t ", 0), Ok(vec![]));
        assert_eq!(spec.validate_values(&[]), Ok(vec![]));
        assert_eq!(spec.parse_args(b"true", 0), Ok(vec![Value::Bool(true)]));
    }

    #[test]
    fn missing_and_excess_arguments_have_original_spans() {
        let spec = command(ArgType::Bool);
        let missing = spec.parse_args(b" \t", 10).unwrap_err();
        assert_eq!(missing.argument.as_deref(), Some("value"));
        assert_eq!(missing.span, Some(12..12));
        let excess = spec.parse_args(b"true \"extra words\"", 10).unwrap_err();
        assert_eq!(excess.argument, None);
        assert_eq!(excess.span, Some(15..28));
        assert!(spec.validate_values(&[]).is_err());
        assert!(
            spec.validate_values(&[Value::Bool(true), Value::Bool(false)])
                .is_err()
        );
    }

    #[test]
    fn numeric_errors_retain_quotes_and_undecoded_utf8_offsets() {
        let mut spec = string_command(16);
        spec.args
            .push(argument("count", ArgType::U64 { min: 1, max: 4 }));
        let request = "test \"é\" \"9\"";
        let (_, tail, offset) = split_request(request.as_bytes()).unwrap();
        let error = spec.parse_args(tail, offset).unwrap_err();
        assert_eq!(error.argument.as_deref(), Some("count"));
        assert_eq!(error.span, Some(10..13));
        assert_eq!(&request.as_bytes()[error.span.unwrap()], b"\"9\"");
        let spec = command(ArgType::U64 {
            min: 0,
            max: u64::MAX,
        });
        let error = spec.parse_args(b"\"18446744073709551616\"", 7).unwrap_err();
        assert_eq!(error.argument.as_deref(), Some("value"));
        assert_eq!(error.span, Some(7..29));
        let error = spec.parse_args(br#""1\"2""#, 7).unwrap_err();
        assert_eq!(error.span, Some(7..13));
    }

    #[test]
    fn malformed_quotes_fragments_and_unsupported_escapes_are_rejected() {
        let spec = string_command(64);
        for text in [
            "\"unclosed",
            "\"end\\",
            r#""a\nb""#,
            r#""a\tb""#,
            r#""a\qb""#,
            r#""a"b"#,
            r#"a"b""#,
            r#""a""b""#,
        ] {
            let error = spec.parse_args(text.as_bytes(), 5).unwrap_err();
            assert_eq!(error.argument.as_deref(), Some("value"));
            assert_eq!(error.span.as_ref().unwrap().start, 5);
            assert!(error.span.unwrap().end <= 5 + text.len());
        }
    }

    #[test]
    fn invalid_utf8_is_rejected_with_source_byte_spans() {
        let spec = string_command(64);
        let error = spec.parse_args(&[b'"', 0xff, b'"'], 5).unwrap_err();
        assert_eq!(error.span, Some(6..7));
        assert_eq!(
            split_request(&[b'a', b' ', 0xff]).unwrap_err().span,
            Some(2..3)
        );
        assert_eq!(
            spec.parse_args(&[0xe2, 0x82], 2).unwrap_err().span,
            Some(2..4)
        );
    }

    #[test]
    fn nul_controls_and_quoted_tabs_are_rejected_in_text_and_values() {
        let spec = string_command(64);
        for text in ["a\0b", "a\nb", "a\rb", "a\u{7f}b", "a\u{85}b", "\"a\tb\""] {
            assert!(
                spec.parse_args(text.as_bytes(), 0).is_err(),
                "text: {text:?}"
            );
            assert!(spec.validate_values(&[Value::String(text.into())]).is_err());
        }
        for text in [
            "test a\0b",
            "test a\nb",
            "test a\rb",
            "test a\u{7f}b",
            "test a\u{85}b",
        ] {
            assert!(split_request(text.as_bytes()).is_err());
        }
        assert!(split_request(b"test \"a\tb\"").is_err());
        assert!(split_request(br#"test "a\"""#).is_ok());
        assert!(split_request(b"test\ta\tb").is_ok());
        assert_eq!(
            spec.parse_args(b"\"a\tb\"", 10).unwrap_err().span,
            Some(10..15)
        );
    }

    #[test]
    fn structured_text_limit_sums_strings_and_enums_before_cloning() {
        let mut spec = string_command(MAX_TAIL_BYTES);
        spec.args.push(argument(
            "mode",
            ArgType::Enum {
                values: vec!["x".repeat(2048)],
            },
        ));
        let at_limit = vec![
            Value::String("s".repeat(2048)),
            Value::Enum("x".repeat(2048)),
        ];
        assert_eq!(spec.validate_values(&at_limit), Ok(at_limit));
        let over_limit = vec![
            Value::String("s".repeat(2049)),
            Value::Enum("x".repeat(2048)),
        ];
        let error = spec.validate_values(&over_limit).unwrap_err();
        assert!(error.message.contains("in total"));
        assert_eq!(error.argument.as_deref(), Some("mode"));
        let too_many = vec![Value::Bool(false); MAX_ARGUMENTS + 1];
        assert!(
            spec.validate_values(&too_many)
                .unwrap_err()
                .message
                .contains("too many")
        );
    }

    #[test]
    fn offset_overflow_is_rejected_without_panicking() {
        let spec = string_command(64);
        assert!(spec.parse_args(b"x", usize::MAX).is_err());
        let error = spec.parse_args(b"", usize::MAX).unwrap_err();
        assert_eq!(error.span, Some(usize::MAX..usize::MAX));
    }

    #[test]
    fn invalid_schema_names_argument_counts_and_order_are_rejected() {
        for name in ["", "bad name", "é", "bad/name"] {
            assert!(CommandSpec::new(name, "").validate().is_err());
            let mut spec = command(ArgType::Bool);
            spec.args[0].name = name.into();
            assert!(spec.validate().is_err());
        }
        let mut spec = CommandSpec::new("test", "");
        for index in 0..MAX_ARGUMENTS {
            spec.args
                .push(argument(&format!("arg{index}"), ArgType::Bool));
        }
        assert!(spec.validate().is_ok());
        spec.args.push(argument("overflow", ArgType::Bool));
        assert!(spec.validate().is_err());
        let mut spec = command(ArgType::Bool);
        spec.args.push(argument("value", ArgType::Bool));
        assert!(spec.validate().is_err());
        spec.args[1].name = "second".into();
        spec.args[0].required = false;
        assert!(spec.validate().is_err());
    }

    #[test]
    fn invalid_schema_ranges_limits_and_enum_sets_are_rejected() {
        for kind in [
            ArgType::I64 { min: 1, max: -1 },
            ArgType::U64 { min: 2, max: 1 },
            ArgType::String {
                max_bytes: MAX_TAIL_BYTES + 1,
            },
            ArgType::Enum { values: vec![] },
            ArgType::Enum {
                values: vec!["a".into(), "a".into()],
            },
            ArgType::Enum {
                values: vec!["bad\tvalue".into()],
            },
            ArgType::Enum {
                values: vec!["x".repeat(MAX_TAIL_BYTES + 1)],
            },
        ] {
            assert!(command(kind).validate().is_err());
        }
    }

    #[test]
    fn invalid_defaults_are_rejected_before_either_request_form() {
        for (kind, default) in [
            (ArgType::Bool, Value::String("true".into())),
            (ArgType::String { max_bytes: 1 }, Value::String("é".into())),
            (
                ArgType::String { max_bytes: 8 },
                Value::String("bad\0".into()),
            ),
            (ArgType::I64 { min: 0, max: 1 }, Value::I64(-1)),
            (ArgType::U64 { min: 0, max: 1 }, Value::U64(2)),
            (
                ArgType::Enum {
                    values: vec!["a".into()],
                },
                Value::Enum("b".into()),
            ),
        ] {
            let mut spec = command(kind);
            spec.args[0].required = false;
            spec.args[0].default = Some(default);
            assert!(spec.validate().is_err());
            assert!(spec.validate_values(&[]).is_err());
            assert!(spec.parse_args(b"", 0).is_err());
        }
    }

    #[test]
    fn required_defaults_and_defaults_after_omittable_positions_are_rejected() {
        let mut spec = command(ArgType::Bool);
        spec.args[0].default = Some(Value::Bool(true));
        assert!(spec.validate().is_err());
        spec.args[0].required = false;
        spec.args[0].default = None;
        spec.args.push(ArgumentSpec {
            name: "later".into(),
            kind: ArgType::Bool,
            required: false,
            default: Some(Value::Bool(false)),
        });
        assert!(spec.validate().is_err());
    }

    #[test]
    fn typed_output_requires_a_known_kind_and_bounded_fixed_size() {
        let mut spec = CommandSpec::new("test", "");
        spec.output.kind = OutputKind::Unknown;
        assert!(spec.validate().is_err());
        spec.output = OutputSpec {
            kind: OutputKind::Text,
            fixed_len: Some(MAX_OUTPUT_BYTES),
        };
        assert!(spec.validate().is_ok());
        spec.output.fixed_len = Some(MAX_OUTPUT_BYTES + 1);
        assert!(spec.validate().is_err());
        spec.output.fixed_len = Some(0);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn metadata_counts_string_defaults_enum_values_examples_and_records() {
        let mut spec = CommandSpec::new("test", "summary");
        spec.args.push(ArgumentSpec {
            name: "choice".into(),
            kind: ArgType::Enum {
                values: vec!["alpha".into(), "beta".into()],
            },
            required: false,
            default: Some(Value::Enum("alpha".into())),
        });
        spec.args.push(ArgumentSpec {
            name: "label".into(),
            kind: ArgType::String { max_bytes: 8 },
            required: false,
            default: Some(Value::String("hello".into())),
        });
        spec.examples.push("test beta".into());
        let string_bytes = "test".len()
            + "summary".len()
            + "choice".len()
            + "alpha".len()
            + "beta".len()
            + "alpha".len()
            + "label".len()
            + "hello".len()
            + "test beta".len();
        let record_bytes =
            size_of::<CommandSpec>() + 2 * size_of::<ArgumentSpec>() + 3 * size_of::<String>();
        assert_eq!(spec.metadata_bytes(), record_bytes + string_bytes);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn metadata_total_is_bounded_at_64_kib() {
        let mut spec = CommandSpec::new("test", "");
        let remaining = MAX_METADATA_BYTES - spec.metadata_bytes();
        spec.examples
            .push("x".repeat(remaining - size_of::<String>()));
        assert_eq!(spec.metadata_bytes(), MAX_METADATA_BYTES);
        assert!(spec.validate().is_ok());
        spec.examples[0].push('x');
        assert!(spec.validate().is_err());
        assert_eq!(spec.usage(), "invalid command schema");
    }

    #[test]
    fn usage_is_derived_from_types_limits_and_explicit_defaults() {
        let mut spec = command(ArgType::String { max_bytes: 8 });
        spec.args.push(ArgumentSpec {
            name: "count".into(),
            kind: ArgType::I64 { min: -1, max: 9 },
            required: false,
            default: Some(Value::I64(2)),
        });
        spec.args.push(ArgumentSpec {
            name: "mode".into(),
            kind: ArgType::Enum {
                values: vec!["a".into(), "two words".into()],
            },
            required: false,
            default: Some(Value::Enum("two words".into())),
        });
        assert_eq!(
            spec.usage(),
            "test <value:string(max_bytes=8)> [count:i64(-1..=9)=2] [mode:enum{\"a\",\"two words\"}=\"two words\"]"
        );
        spec.args.push(ArgumentSpec {
            name: "flag".into(),
            kind: ArgType::Bool,
            required: false,
            default: Some(Value::Bool(false)),
        });
        assert!(spec.usage().ends_with("[flag:bool=false]"));
    }

    #[test]
    fn diagnostics_are_bounded_without_echoing_request_contents() {
        let spec = command(ArgType::Bool);
        let input = "x".repeat(MAX_TAIL_BYTES);
        let error = spec.parse_args(input.as_bytes(), 0).unwrap_err();
        assert!(
            error.message.len() + error.argument.as_ref().map_or(0, String::len)
                <= MAX_DIAGNOSTIC_BYTES
        );
        assert!(!error.message.contains(&input));
        let mut invalid = command(ArgType::Bool);
        invalid.args[0].name = "🦀".repeat(1000);
        let error = invalid.validate().unwrap_err();
        assert!(
            error.message.len() + error.argument.as_ref().map_or(0, String::len)
                <= MAX_DIAGNOSTIC_BYTES
        );
        assert!(error.argument.unwrap().len() <= MAX_NAME_BYTES);
    }
}
