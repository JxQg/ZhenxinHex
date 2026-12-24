use crate::http::{get, LcuError};

pub async fn get_phase() -> Result<String, LcuError> {
    get("lol-gameflow/v1/gameflow-phase").await
}
