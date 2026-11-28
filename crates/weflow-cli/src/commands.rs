//! 各个子命令，每个一个文件：命令的 clap 定义（`XxxCommand`、`XxxSubcommand` 及其参数）和执行它的函数放在一起。

pub(crate) mod analytics;
pub(crate) mod backup;
pub(crate) mod biz;
pub(crate) mod cache;
pub(crate) mod chat;
pub(crate) mod config;
pub(crate) mod db;
pub(crate) mod export;
pub(crate) mod group;
pub(crate) mod image;
pub(crate) mod insight;
pub(crate) mod key;
pub(crate) mod report;
pub(crate) mod serve;
pub(crate) mod sns;
pub(crate) mod video;
pub(crate) mod web;
