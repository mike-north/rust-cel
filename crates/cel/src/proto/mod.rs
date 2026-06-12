//! `FileDescriptorSet`-backed descriptor provider (requires the `proto` feature).
//!
//! This module provides [`FileDescriptorSetProvider`], a
//! [`DescriptorProvider`](crate::DescriptorProvider) implementation that answers
//! every descriptor query — message/field/enum/extension metadata, presence
//! rules, derived defaults, JSON-name overrides — and, crucially, performs
//! protobuf wire decode/encode for *arbitrary* registered message types through
//! dynamic reflection.  That reflective decode/encode is what lets
//! `google.protobuf.Any` pack and unpack work for any user-defined type, not
//! just a hardcoded handful.
//!
//! # Feature gate
//!
//! This module is only compiled when the `proto` feature is enabled, because it
//! pulls in the `protobuf` crate's reflection runtime.  Enable it with:
//!
//! ```toml
//! cel = { version = "*", features = ["proto"] }
//! ```

mod dynamic;
mod provider;
mod type_map;

pub use provider::FileDescriptorSetProvider;
