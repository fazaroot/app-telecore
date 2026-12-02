//! Router HTTP: semua endpoint REST + WebSocket.
//!
//! - `/api/health` dan `/api/webhooks/telegram/*` TANPA auth.
//! - Semua `/api/*` lainnya WAJIB header `X-API-Key` (middleware auth).
//! - Rate limit per IP berlaku untuk semua route.

pub mod ai_providers;
pub mod analytics;
pub mod automation;
pub mod backups;
pub mod bots;
pub mod channels;
pub mod commands;
pub mod crm;
pub mod groups;
pub mod health;
pub mod inbox;
pub mod knowledge;
pub mod logs;
pub mod mcp;
pub mod messages;
pub mod migration;
pub mod notifications;
pub mod outgoing_webhooks;
pub mod payments;
pub mod scheduler;
pub mod security;
pub mod settings;
pub mod users;
pub mod watchdog;
pub mod webhooks;

use axum::{
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, post, put},
    Router,
};
use tower_http::cors::CorsLayer;

use crate::middleware::{auth_middleware, rate_limit_middleware};
use crate::state::AppState;
use crate::websocket;

pub fn build_router(state: AppState) -> Router<()> {
    // Migrasi data (v1.6): unggahan paket bisa besar -> batas body 64 MB
    // khusus route ini (lebih besar dari batas global 55 MB).
    let migration = Router::new()
        .route("/migration/export", post(migration::export_migration))
        .route("/migration/preview", post(migration::preview_migration))
        .route("/migration/import", post(migration::import_migration))
        .route(
            "/migration/export-to-telegram",
            post(migration::export_to_telegram),
        )
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024));

    // Restore dari file unggahan (v1.7): file backup bisa sampai 100 MB,
    // jadi batas body route ini 105 MB (handler menolak file > 100 MB).
    let backup_upload = Router::new()
        .route("/backups/restore-upload", post(backups::restore_backup_upload))
        .layer(DefaultBodyLimit::max(105 * 1024 * 1024));

    let api = Router::new()
        // Bots
        .route("/bots", get(bots::list_bots).post(bots::create_bot))
        .route("/bots/export", get(bots::export_bots))
        .route("/bots/import", post(bots::import_bots))
        .route(
            "/bots/:id",
            get(bots::get_bot).put(bots::update_bot).delete(bots::delete_bot),
        )
        .route("/bots/:id/connect", post(bots::connect_bot))
        .route("/bots/:id/disconnect", post(bots::disconnect_bot))
        .route("/bots/:id/test", post(bots::test_bot))
        .route(
            "/bots/:id/config",
            get(bots::get_config).put(bots::update_config),
        )
        .route("/bots/:id/webhook", post(bots::set_bot_webhook))
        // AI per bot (v1.2)
        .route("/bots/:id/ai", put(ai_providers::update_bot_ai))
        // Messages
        // POST /messages = kirim (dipakai frontend); /messages/send alias lama.
        .route(
            "/messages",
            get(messages::list_messages).post(messages::send_message),
        )
        .route("/messages/send", post(messages::send_message))
        .route("/messages/search", get(messages::search_messages))
        .route("/messages/preview", post(messages::preview_template))
        .route("/messages/broadcast", post(messages::create_broadcast))
        .route(
            "/messages/broadcast/:id",
            get(messages::get_broadcast_status),
        )
        .route("/messages/send-media", post(messages::send_media_multipart))
        .route("/messages/history", get(messages::message_history))
        .route("/messages/:id/retry", post(messages::retry_message))
        // Poll & sticker (v1.2)
        .route("/messages/poll", post(messages::send_poll))
        .route("/messages/sticker", post(messages::send_sticker))
        // Commands
        .route(
            "/commands",
            get(commands::list_commands).post(commands::create_command),
        )
        .route(
            "/commands/:id",
            get(commands::get_command)
                .put(commands::update_command)
                .delete(commands::delete_command),
        )
        .route("/commands/:id/test", post(commands::test_command))
        // Users
        .route("/users", get(users::list_users))
        .route("/users/export", get(users::export_users))
        .route("/users/:id", get(users::get_user).put(users::update_user))
        .route("/users/:id/block", post(users::block_user))
        .route("/users/:id/unblock", post(users::unblock_user))
        // CRM v1.3: tags + notes per user, timeline
        .route(
            "/users/:id/tags",
            get(crm::list_user_tags).post(crm::assign_user_tag),
        )
        .route("/users/:id/tags/:tag_id", delete(crm::remove_user_tag))
        .route(
            "/users/:id/notes",
            get(crm::list_user_notes).post(crm::create_user_note),
        )
        .route("/users/:id/notes/:note_id", delete(crm::delete_user_note))
        .route("/users/:id/timeline", get(crm::get_user_timeline))
        // CRM v1.3: tags
        .route("/tags", get(crm::list_tags).post(crm::create_tag))
        .route(
            "/tags/:id",
            put(crm::update_tag).delete(crm::delete_tag),
        )
        // CRM v1.3: segmen
        .route(
            "/segments",
            get(crm::list_segments).post(crm::create_segment),
        )
        .route("/segments/preview", post(crm::preview_segment))
        .route(
            "/segments/:id",
            get(crm::get_segment)
                .put(crm::update_segment)
                .delete(crm::delete_segment),
        )
        .route("/segments/:id/members", get(crm::segment_members_handler))
        .route("/segments/:id/follow-up", post(crm::segment_follow_up))
        // Groups
        .route("/groups", get(groups::list_groups))
        .route(
            "/groups/:id",
            get(groups::get_group).put(groups::update_group_settings),
        )
        .route(
            "/groups/:id/settings",
            get(groups::get_group_settings).put(groups::update_group_settings_v13),
        )
        .route("/groups/:id/stats", get(groups::group_stats))
        .route("/groups/:id/moderation-log", get(groups::moderation_log))
        .route("/groups/:id/moderation-logs", get(groups::moderation_logs))
        .route("/groups/:id/moderate", post(groups::moderate))
        // Automation
        .route(
            "/automation",
            get(automation::list_workflows).post(automation::create_workflow),
        )
        .route("/automation/executions", get(automation::list_executions))
        .route(
            "/automation/:id/executions",
            get(automation::list_workflow_executions),
        )
        .route(
            "/automation/:id",
            get(automation::get_workflow)
                .put(automation::update_workflow)
                .delete(automation::delete_workflow),
        )
        .route("/automation/:id/toggle", post(automation::toggle_workflow))
        // Scheduler
        .route(
            "/scheduler",
            get(scheduler::list_tasks).post(scheduler::create_task),
        )
        .route("/scheduler/history", get(scheduler::task_history))
        .route(
            "/scheduler/:id/history",
            get(scheduler::task_history_for_task),
        )
        .route(
            "/scheduler/:id",
            get(scheduler::get_task)
                .put(scheduler::update_task)
                .delete(scheduler::delete_task),
        )
        .route("/scheduler/:id/pause", post(scheduler::pause_task))
        .route("/scheduler/:id/resume", post(scheduler::resume_task))
        // Analytics
        .route("/analytics/summary", get(analytics::summary))
        .route("/analytics/export", get(analytics::export))
        .route("/analytics/per-bot", get(analytics::per_bot))
        .route("/analytics/per-bot/export", get(analytics::per_bot_export))
        // Live logs (v1.1)
        .route("/logs", get(logs::list_logs))
        // Outgoing webhooks (v1.1)
        .route(
            "/outgoing-webhooks",
            get(outgoing_webhooks::list_webhooks).post(outgoing_webhooks::create_webhook),
        )
        .route(
            "/outgoing-webhooks/:id",
            get(outgoing_webhooks::get_webhook)
                .put(outgoing_webhooks::update_webhook)
                .delete(outgoing_webhooks::delete_webhook),
        )
        .route(
            "/outgoing-webhooks/:id/deliveries",
            get(outgoing_webhooks::list_deliveries),
        )
        .route(
            "/outgoing-webhooks/:id/test",
            post(outgoing_webhooks::test_webhook),
        )
        .route(
            "/outgoing-webhooks/:id/deliveries/:delivery_id/retry",
            post(outgoing_webhooks::retry_delivery),
        )
        // Notifications
        .route("/notifications", get(notifications::list_notifications))
        .route("/notifications/read-all", post(notifications::mark_all_read))
        .route("/notifications/:id/read", post(notifications::mark_read))
        .route(
            "/notifications/:id",
            delete(notifications::delete_notification),
        )
        // Security
        .route("/security/status", get(security::status))
        .route("/security/change-pin", post(security::change_pin))
        .route("/security/lock", post(security::lock))
        .route("/security/unlock", post(security::unlock))
        .route("/security/sessions", get(security::list_sessions))
        // Personal API tokens (v1.1)
        .route(
            "/security/tokens",
            get(security::list_tokens).post(security::create_token),
        )
        .route("/security/tokens/:id", delete(security::delete_token))
        // Backups
        .route(
            "/backups",
            get(backups::list_backups).post(backups::create_backup),
        )
        .route("/backups/auto-settings", get(backups::get_auto_settings).put(backups::update_auto_settings))
        .route("/backups/:id/restore", post(backups::restore_backup))
        .route(
            "/backups/:id/send-to-telegram",
            post(backups::send_backup_to_telegram),
        )
        .route("/backups/:id", delete(backups::delete_backup))
        // Inbox (v1.2)
        .route("/inbox", get(inbox::list_inbox))
        .route("/inbox/:chat_id", get(inbox::get_conversation))
        .route("/inbox/:chat_id/reply", post(inbox::reply_conversation))
        // AI providers (v1.2)
        .route(
            "/ai-providers",
            get(ai_providers::list_providers).post(ai_providers::create_provider),
        )
        .route(
            "/ai-providers/:id",
            get(ai_providers::get_provider)
                .put(ai_providers::update_provider)
                .delete(ai_providers::delete_provider),
        )
        .route("/ai-providers/:id/test", post(ai_providers::test_provider))
        // AI Knowledge Base + leads (v1.8)
        .route(
            "/knowledge/bases",
            get(knowledge::list_bases).post(knowledge::create_base),
        )
        .route(
            "/knowledge/bases/:id",
            put(knowledge::update_base).delete(knowledge::delete_base),
        )
        .route(
            "/knowledge/bases/:id/documents",
            get(knowledge::list_documents).post(knowledge::upload_document),
        )
        .route(
            "/knowledge/documents/:id",
            delete(knowledge::delete_document),
        )
        .route("/knowledge/search", post(knowledge::search))
        .route("/knowledge/leads", get(knowledge::list_leads))
        // Watchdog (v1.2)
        .route("/watchdog/status", get(watchdog::get_status))
        .route("/watchdog/settings", put(watchdog::update_settings))
        // Payments / Stars (v1.2)
        .route(
            "/payments/products",
            get(payments::list_products).post(payments::create_product),
        )
        .route(
            "/payments/products/:id",
            put(payments::update_product).delete(payments::delete_product),
        )
        .route("/payments/orders", get(payments::list_orders))
        .route("/payments/:product_id/invoice", post(payments::create_invoice))
        // Channels (v1.2)
        .route("/channels", get(channels::list_channels))
        .route("/channels/:chat_id/post", post(channels::post_channel))
        .route("/channels/:chat_id/schedule", post(channels::schedule_channel))
        // Settings
        .route(
            "/settings",
            get(settings::get_settings).put(settings::update_settings),
        )
        .merge(migration)
        .merge(backup_upload)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    // MCP server (v1.1): POST /mcp di root, auth X-API-Key yang sama
    // dengan API (env key atau personal token).
    let mcp = Router::new()
        .route("/mcp", post(mcp::mcp_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    Router::new()
        .route("/api/health", get(health::health))
        .route(
            "/api/webhooks/telegram/:bot_id",
            post(webhooks::telegram_webhook),
        )
        .route("/ws", get(websocket::ws_handler))
        .merge(mcp)
        .nest("/api", api)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ))
        // Batas body 55 MB: kirim media via JSON data URL (base64) bisa besar.
        .layer(DefaultBodyLimit::max(55 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(state)
}
