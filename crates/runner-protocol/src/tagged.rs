//! Shared tag definitions for typed messages and codec dispatch.

macro_rules! tagged_enum {
    ($(#[$meta:meta])* $name:ident $(with $kind:ident)? { $(
        $(#[$docs:meta])*
        $variant:ident $(($payload:ty))? = $tag:literal
    ),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = "type")]
        pub enum $name {
            $($(#[$docs])* #[serde(rename = $tag)] $variant $(($payload))?,)+
        }

        tagged_enum!(@tags $name $(with $kind)? {
            $($(#[$docs])* $variant = $tag),+
        });
    };

    (@tags $name:ident {
        $($(#[$docs:meta])* $variant:ident = $tag:literal),+
    }) => {
        impl $name {
            pub(crate) fn recognizes(type_name: &str) -> bool {
                matches!(type_name, $($tag)|+)
            }
        }
    };

    (@tags $name:ident with $kind:ident {
        $($(#[$docs:meta])* $variant:ident = $tag:literal),+
    }) => {
        /// The wire discriminator for a built-in event.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $kind {
            $($(#[$docs])* $variant,)+
        }

        impl $name {
            /// Identify this event by its built-in kind.
            pub fn kind(&self) -> $kind {
                match self {
                    $(Self::$variant { .. } => $kind::$variant,)+
                }
            }
        }

        impl $kind {
            /// Look up a kind by its wire tag.
            pub fn from_tag(tag: &str) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant),)+
                    _ => None,
                }
            }

            /// Return the wire tag of this kind.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $tag,)+
                }
            }
        }
    };
}

pub(crate) use tagged_enum;
