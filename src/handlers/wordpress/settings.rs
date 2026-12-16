//! サイトの設定のツール

use super::*;

impl WordPressHandler {
    /// Get WordPress site settings
    pub async fn get_settings(&self) -> Result<WordPressSettings, McpError> {
        let url = format!("{}/wp-json/wp/v2/settings", self.base_url);

        let mut request = self.client.get(&url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!("Retrieving WordPress settings");
        let response = self.execute_request_with_retry(request).await?;
        let settings: WordPressSettings = serde_json::from_value(response)?;
        Ok(settings)
    }

    /// Update WordPress site settings
    pub async fn update_settings(
        &self,
        params: SettingsUpdateParams,
    ) -> Result<WordPressSettings, McpError> {
        let url = format!("{}/wp-json/wp/v2/settings", self.base_url);

        let mut settings_data = serde_json::Map::new();

        if let Some(title) = params.title {
            settings_data.insert("title".to_string(), serde_json::Value::String(title));
        }
        if let Some(description) = params.description {
            settings_data.insert(
                "description".to_string(),
                serde_json::Value::String(description),
            );
        }
        if let Some(timezone) = params.timezone {
            settings_data.insert("timezone".to_string(), serde_json::Value::String(timezone));
        }
        if let Some(show_on_front) = params.show_on_front {
            settings_data.insert(
                "show_on_front".to_string(),
                serde_json::Value::String(show_on_front),
            );
        }
        if let Some(page_on_front) = params.page_on_front {
            settings_data.insert(
                "page_on_front".to_string(),
                serde_json::Value::Number(page_on_front.into()),
            );
        }
        if let Some(page_for_posts) = params.page_for_posts {
            settings_data.insert(
                "page_for_posts".to_string(),
                serde_json::Value::Number(page_for_posts.into()),
            );
        }
        if let Some(posts_per_page) = params.posts_per_page {
            settings_data.insert(
                "posts_per_page".to_string(),
                serde_json::Value::Number(posts_per_page.into()),
            );
        }
        if let Some(default_category) = params.default_category {
            settings_data.insert(
                "default_category".to_string(),
                serde_json::Value::Number(default_category.into()),
            );
        }
        if let Some(language) = params.language {
            settings_data.insert("language".to_string(), serde_json::Value::String(language));
        }

        let mut request = self
            .client
            .post(&url)
            .json(&serde_json::Value::Object(settings_data));

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!("Updating WordPress settings");
        let response = self.execute_request_with_retry(request).await?;
        let settings: WordPressSettings = serde_json::from_value(response)?;
        Ok(settings)
    }

    /// Set front page to static page
    pub async fn set_front_page(&self, page_id: u64) -> Result<WordPressSettings, McpError> {
        let params = SettingsUpdateParams {
            show_on_front: Some("page".to_string()),
            page_on_front: Some(page_id),
            ..Default::default()
        };
        self.update_settings(params).await
    }

    /// Set front page to latest posts
    pub async fn set_front_page_to_posts(
        &self,
        posts_page_id: Option<u64>,
    ) -> Result<WordPressSettings, McpError> {
        let params = SettingsUpdateParams {
            show_on_front: Some("posts".to_string()),
            page_for_posts: posts_page_id,
            ..Default::default()
        };
        self.update_settings(params).await
    }
}
