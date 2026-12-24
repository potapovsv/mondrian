use crate::{DiscoverRequest, ExecuteRequest, ExecuteResult, Rowset};

#[async_trait::async_trait]
pub trait XmlaEngine: Send + Sync {
    async fn discover(&self, request: DiscoverRequest) -> mondrian::Result<Rowset>;

    async fn execute(&self, request: ExecuteRequest) -> mondrian::Result<ExecuteResult>;
}
