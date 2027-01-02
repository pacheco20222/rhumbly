use crate::{ByteRange, CoreError, RelativePath};
use serde::Serialize;
use std::str::FromStr;

/// Maximum number of syntactic references retained per file.
pub const MAX_REFERENCES: usize = 200_000;

/// The syntactic role of an extracted reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    /// A call site, including explicit constructor calls in C# and PHP, and a JSX component
    /// element, which the JSX runtime turns into a call of the component.
    Call,
    /// A Rust macro invocation. Arguments inside the invocation stay unparsed.
    MacroCall,
    /// A name passed as an argument that may name a method, such as C#'s `Map("/", Api.Get)`.
    /// Syntax alone cannot tell it from a property or constant, so a query reports it only when
    /// receiver evidence leads to a method.
    MethodValue,
}

impl ReferenceKind {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::MacroCall => "macro_call",
            Self::MethodValue => "method_value",
        }
    }
}

impl FromStr for ReferenceKind {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "call" => Ok(Self::Call),
            "macro_call" => Ok(Self::MacroCall),
            "method_value" => Ok(Self::MethodValue),
            _ => Err(CoreError::InvalidReferenceKind),
        }
    }
}

/// The syntactic form of a call receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiverKind {
    /// No receiver was written.
    None,
    /// A keyword naming the current type or module: `self`, `Self`, `crate`, `super` in Rust,
    /// `this` in C#, and `$this`, `self`, `static` or `namespace\` in PHP.
    SelfLike,
    /// A keyword naming the base type: C#'s `base` and PHP's `parent`.
    SuperLike,
    /// A plain name or path written before the callee.
    Path,
    /// Any other receiver expression.
    Expression,
}

impl ReceiverKind {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SelfLike => "self_like",
            Self::SuperLike => "super_like",
            Self::Path => "path",
            Self::Expression => "expression",
        }
    }
}

impl FromStr for ReceiverKind {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "none" => Ok(Self::None),
            "self_like" => Ok(Self::SelfLike),
            "super_like" => Ok(Self::SuperLike),
            "path" => Ok(Self::Path),
            "expression" => Ok(Self::Expression),
            _ => Err(CoreError::InvalidReceiverKind),
        }
    }
}

/// Lexical scope established during extraction for a plain call with no receiver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlainScope {
    /// Lexical scoping proves the call names the unique non-method function in the same file.
    File,
    /// Go only: the name is unbound in the file with no dot import and may reach the unique
    /// top-level function in the same directory.
    Package,
}

impl PlainScope {
    /// Returns the stable wire and storage label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Package => "package",
        }
    }

    /// Whether a plain call at `call` can reach a definition at `definition` under this scope.
    ///
    /// For `File`, paths must be equal. For `Package`, both paths must share a directory and a
    /// call in a non-`_test.go` file never reaches a `_test.go` file.
    pub fn reaches(self, call: &RelativePath, definition: &RelativePath) -> bool {
        match self {
            Self::File => call == definition,
            Self::Package => {
                parent_dir(call) == parent_dir(definition)
                    && (call.as_str().ends_with("_test.go")
                        || !definition.as_str().ends_with("_test.go"))
            }
        }
    }
}

fn parent_dir(path: &RelativePath) -> &str {
    path.as_str()
        .rsplit_once('/')
        .map_or("", |(directory, _)| directory)
}

impl FromStr for PlainScope {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "file" => Ok(Self::File),
            "package" => Ok(Self::Package),
            _ => Err(CoreError::InvalidPlainScope),
        }
    }
}

/// A syntactic reference whose spelling and location are explicit in source.
#[derive(Debug)]
pub struct ExtractedReference {
    /// Syntactic role.
    pub kind: ReferenceKind,
    /// Last segment of the callee's source spelling.
    pub name: String,
    /// Plain qualifier with dot-separated segments.
    pub qualifier: Option<String>,
    /// Syntactic form of the receiver.
    pub receiver: ReceiverKind,
    /// Syntactic type hint for an expression receiver.
    pub receiver_type: Option<String>,
    /// Encoded [`crate::ReceiverPath`] of an expression receiver: a type head followed by
    /// member accesses.
    pub receiver_path: Option<String>,
    /// Full name of the PHP class written before `::`, segments joined by `\`. For an
    /// expression, the class that its static chain starts from.
    pub receiver_class: Option<String>,
    /// Lexical scope proven for a plain call (`ReceiverKind::None`, `ReferenceKind::Call`).
    pub plain_scope: Option<PlainScope>,
    /// Ordinal of the [`crate::ExtractedImportName`] whose binding lexical scope proves for
    /// this call's callee (`f()`) or receiver (`u.f()`).
    pub import_ordinal: Option<u32>,
    /// Number of syntactic arguments, when known.
    pub argument_count: Option<u32>,
    /// Source range of the callee's name.
    pub name_range: ByteRange,
    /// Entire call expression.
    pub range: ByteRange,
    /// Ordinal of the innermost enclosing symbol, if any.
    pub enclosing: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> Result<RelativePath, CoreError> {
        RelativePath::new(value)
    }

    #[test]
    fn plain_scope_labels_round_trip() {
        for (scope, label) in [(PlainScope::File, "file"), (PlainScope::Package, "package")] {
            assert_eq!(scope.as_str(), label);
            assert_eq!(label.parse::<PlainScope>(), Ok(scope));
        }
        assert_eq!(
            "other".parse::<PlainScope>(),
            Err(CoreError::InvalidPlainScope)
        );
    }

    #[test]
    fn plain_scope_path_reachability_enforces_file_dir_and_go_tests() -> Result<(), CoreError> {
        assert!(PlainScope::File.reaches(&path("a/x.rs")?, &path("a/x.rs")?));
        assert!(!PlainScope::File.reaches(&path("a/x.rs")?, &path("b/x.rs")?));

        assert!(PlainScope::Package.reaches(&path("a.go")?, &path("b.go")?));
        assert!(PlainScope::Package.reaches(&path("pkg/a.go")?, &path("pkg/b.go")?));
        assert!(!PlainScope::Package.reaches(&path("pkg/a.go")?, &path("other/b.go")?));
        assert!(!PlainScope::Package.reaches(&path("pkg/a.go")?, &path("pkg/a_test.go")?));
        assert!(PlainScope::Package.reaches(&path("pkg/a_test.go")?, &path("pkg/a.go")?));
        assert!(PlainScope::Package.reaches(&path("pkg/a_test.go")?, &path("pkg/b_test.go")?));
        Ok(())
    }
}
