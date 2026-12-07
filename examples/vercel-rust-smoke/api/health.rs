use vercel_runtime::{Error, Response, ResponseBody, run, service_fn};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    run(service_fn(|_| async { health() })).await
}

fn health() -> Result<Response<ResponseBody>, Error> {
    Ok(Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(ResponseBody::from(r#"{"status":"ok"}"#))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn health_returns_static_json() -> Result<(), Error> {
        let response = health()?;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = response.into_body().collect().await?.to_bytes();
        assert_eq!(body.as_ref(), br#"{"status":"ok"}"#);
        Ok(())
    }
}
