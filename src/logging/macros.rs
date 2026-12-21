//! Log macros used across the service.
//!
//! The syntax mirrors the tracing-style fields the call sites already used:
//! `field = %value` renders with `Display`, `field = ?value` and the
//! `field = value` / bare `field` shorthands render with `Debug`, and a
//! trailing literal with optional format arguments is the message. A
//! `format_args!` field value renders inline.

/// Queues an ERROR-level record.
#[macro_export]
macro_rules! error {
    ($($args:tt)+) => {
        $crate::__hodeco_log!($crate::logging::Level::Error, $($args)+)
    };
}

/// Queues a WARN-level record.
#[macro_export]
macro_rules! warn {
    ($($args:tt)+) => {
        $crate::__hodeco_log!($crate::logging::Level::Warn, $($args)+)
    };
}

/// Queues an INFO-level record.
#[macro_export]
macro_rules! info {
    ($($args:tt)+) => {
        $crate::__hodeco_log!($crate::logging::Level::Info, $($args)+)
    };
}

/// Queues a DEBUG-level record.
#[macro_export]
macro_rules! debug {
    ($($args:tt)+) => {
        $crate::__hodeco_log!($crate::logging::Level::Debug, $($args)+)
    };
}

/// Parses the `field = %value, "message"` call shape into a single
/// [`crate::logging::emit_checked`] call. Fields accumulate from left to right
/// as [`crate::logging::field`] elements; the trailing literal is the message.
#[doc(hidden)]
#[macro_export]
macro_rules! __hodeco_log {
    // Message only, with optional format arguments.
    ($level:expr, $msg:literal $(, $arg:expr)* $(,)?) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::logging::emit_checked(
                level,
                module_path!(),
                ::std::format_args!($msg $(, $arg)*),
                &[],
            );
        }
    }};

    // First field forms. Check the level before evaluating field values so a
    // disabled record does no formatting work.
    ($level:expr, $name:ident = %$value:expr, $($rest:tt)*) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::__hodeco_log!(
                level,
                fields: [
                    $crate::logging::field(
                        ::std::stringify!($name),
                        ::std::string::ToString::to_string(&$value),
                    )
                ],
                $($rest)*
            )
        }
    }};
    ($level:expr, $name:ident = ?$value:expr, $($rest:tt)*) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::__hodeco_log!(
                level,
                fields: [
                    $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $value))
                ],
                $($rest)*
            )
        }
    }};
    ($level:expr, $name:ident = format_args!($($fmt:tt)*), $($rest:tt)*) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::__hodeco_log!(
                level,
                fields: [
                    $crate::logging::field(::std::stringify!($name), ::std::format!($($fmt)*))
                ],
                $($rest)*
            )
        }
    }};
    // `field = value` is tracing's Debug sugar for `field = ?value`.
    ($level:expr, $name:ident = $value:expr, $($rest:tt)*) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::__hodeco_log!(
                level,
                fields: [
                    $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $value))
                ],
                $($rest)*
            )
        }
    }};
    // A bare field name is tracing's shorthand for `name = ?name`.
    ($level:expr, $name:ident, $($rest:tt)*) => {{
        let level = $level;
        if $crate::logging::enabled(level, module_path!()) {
            $crate::__hodeco_log!(
                level,
                fields: [
                    $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $name))
                ],
                $($rest)*
            )
        }
    }};

    // Accumulated field forms.
    ($level:expr, fields: [$($fields:expr),*], $name:ident = %$value:expr, $($rest:tt)*) => {
        $crate::__hodeco_log!(
            $level,
            fields: [
                $($fields),*,
                $crate::logging::field(
                    ::std::stringify!($name),
                    ::std::string::ToString::to_string(&$value),
                )
            ],
            $($rest)*
        )
    };
    ($level:expr, fields: [$($fields:expr),*], $name:ident = ?$value:expr, $($rest:tt)*) => {
        $crate::__hodeco_log!(
            $level,
            fields: [
                $($fields),*,
                $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $value))
            ],
            $($rest)*
        )
    };
    ($level:expr, fields: [$($fields:expr),*], $name:ident = format_args!($($fmt:tt)*), $($rest:tt)*) => {
        $crate::__hodeco_log!(
            $level,
            fields: [
                $($fields),*,
                $crate::logging::field(::std::stringify!($name), ::std::format!($($fmt)*))
            ],
            $($rest)*
        )
    };
    ($level:expr, fields: [$($fields:expr),*], $name:ident = $value:expr, $($rest:tt)*) => {
        $crate::__hodeco_log!(
            $level,
            fields: [
                $($fields),*,
                $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $value))
            ],
            $($rest)*
        )
    };
    ($level:expr, fields: [$($fields:expr),*], $name:ident, $($rest:tt)*) => {
        $crate::__hodeco_log!(
            $level,
            fields: [
                $($fields),*,
                $crate::logging::field(::std::stringify!($name), ::std::format!("{:?}", $name))
            ],
            $($rest)*
        )
    };

    // Terminal: message after the accumulated fields. The entry arm already
    // checked whether this level is enabled.
    ($level:expr, fields: [$($fields:expr),*], $msg:literal $(, $arg:expr)* $(,)?) => {{
        $crate::logging::emit_checked(
            $level,
            module_path!(),
            ::std::format_args!($msg $(, $arg)*),
            &[$($fields),*],
        );
    }};
}
