//! Shared tag definitions for typed messages and codec dispatch.

macro_rules! tagged_enum {
    ($(#[$meta:meta])* $name:ident { $(
        $(#[$docs:meta])*
        $variant:ident $(($payload:ty))? = $tag:literal
    ),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = "type")]
        pub enum $name {
            $($(#[$docs])* #[serde(rename = $tag)] $variant $(($payload))?,)+
        }

        impl $name {
            pub(crate) fn recognizes(type_name: &str) -> bool {
                matches!(type_name, $($tag)|+)
            }
        }
    };
}

pub(crate) use tagged_enum;
