use std::{env, net::SocketAddr, path::PathBuf};

#[derive(Clone)]
pub struct Config {
    pub member_token: String,
    pub admin_token: String,
    pub database_path: PathBuf,
    pub bind_addr: SocketAddr,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let config = Self {
            member_token: env::var("MEMBER_TOKEN").map_err(|_| "缺少 MEMBER_TOKEN")?,
            admin_token: env::var("ADMIN_TOKEN").map_err(|_| "缺少 ADMIN_TOKEN")?,
            database_path: env::var_os("DATABASE_PATH")
                .map_or_else(|| "/data/zhenxinhex.sqlite3".into(), PathBuf::from),
            bind_addr: env::var("BIND_ADDR")
                .unwrap_or_else(|_| "0.0.0.0:8787".into())
                .parse()
                .map_err(|_| "BIND_ADDR 格式错误")?,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        for token in [&self.member_token, &self.admin_token] {
            if token.is_empty() || !token.bytes().all(|v| v.is_ascii_graphic()) {
                return Err("口令须为非空且不含空格的可见 ASCII 字符串".into());
            }
        }
        if self.member_token == self.admin_token {
            return Err("两种口令不能相同".into());
        }
        Ok(())
    }
}
