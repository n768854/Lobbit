
use dotenvy::dotenv;
use std::env;

use serenity::async_trait;
use serenity::model::channel::Message;
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::voice::VoiceState;
use serenity::prelude::*;

struct Handler {
    session_role_id: RoleId,
    lobby_channel_id: ChannelId,
}

#[async_trait]
impl EventHandler for Handler {
    // pingpong
    async fn message(&self, ctx: Context, msg: Message) {
        if msg.content == "!ping" {
            if let Err(why) = msg.channel_id.say(&ctx.http, "Pong!").await {
                println!("Error sending message: {why:?}");
            }
        }
    }

    // 起動時のセッションロール照合
    async fn cache_ready(&self, ctx: Context, guilds: Vec<GuildId>) {
        println!("[STARTUP] Starting role reconciliation...");

        for guild_id in guilds {
            println!("[STARTUP] Checking guild {}", guild_id);

            // キャッシュから現在のVoice Stateを取得
            let connected_users = {
                let Some(guild) = ctx.cache.guild(guild_id) else {
                    eprintln!("[ERROR] Guild {} not found in cache", guild_id);
                    continue;
                };

                guild.voice_states
                    .iter()
                    .filter_map(|(user_id, state)| {
                        state.channel_id.map(|_| *user_id)
                    })
                    .collect::<std::collections::HashSet<UserId>>()
            };

            let lobby_users = {
                let Some(guild) = ctx.cache.guild(guild_id) else {
                    continue;
                };

                guild.voice_states
                    .iter()
                    .filter_map(|(user_id, state)| {
                        if state.channel_id == Some(self.lobby_channel_id) {
                            Some(*user_id)
                        } else {
                            None
                        }
                    })
                    .collect::<std::collections::HashSet<UserId>>()
            };

            println!(
                "[STARTUP] Connected: {}, Lobby: {}",
                connected_users.len(),
                lobby_users.len()
            );

            // Guildのメンバーを全件取得する
            // Discord APIの上限に合わせて1000人ずつ取得
            let mut after: Option<UserId> = None;

            loop {
                let members = match guild_id.members(
                    &ctx.http,
                    Some(1000),
                    after,
                ).await {
                    Ok(members) => members,
                    Err(error) => {
                        eprintln!(
                            "[ERROR] Failed to fetch members in guild {}: {}",
                            guild_id,
                            error
                        );

                        // 取得失敗時は不完全な状態で照合を続けない
                        break;
                    }
                };

                if members.is_empty() {
                    break;
                }

                let page_len = members.len();
                after = members.last().map(|member| member.user.id);

                for member in members {
                    let user_id = member.user.id;
                    let has_role = member.roles.contains(&self.session_role_id);

                    let is_connected = connected_users.contains(&user_id);
                    let is_in_lobby = lobby_users.contains(&user_id);

                    // 切断中なのにセッションロールを持っている
                    if has_role && !is_connected {
                        match ctx.http.remove_member_role(
                            guild_id,
                            user_id,
                            self.session_role_id,
                            Some("Startup session reconciliation"),
                        ).await {
                            Ok(_) => println!(
                                "[STARTUP] Removed stale role from {}",
                                user_id
                            ),
                            Err(error) => eprintln!(
                                "[ERROR] Failed to remove role from {}: {}",
                                user_id,
                                error
                            ),
                        }
                    }

                    // ロビーにいるのにセッションロールを持っていない
                    else if !has_role && is_in_lobby {
                        match ctx.http.add_member_role(
                            guild_id,
                            user_id,
                            self.session_role_id,
                            Some("Startup session reconciliation"),
                        ).await {
                            Ok(_) => println!(
                                "[STARTUP] Granted missing role to {}",
                                user_id
                            ),
                            Err(error) => eprintln!(
                                "[ERROR] Failed to grant role to {}: {}",
                                user_id,
                                error
                            ),
                        }
                    }
                }

                if page_len < 1000 {
                    break;
                }
            }
        }

        println!("[STARTUP] Role reconciliation completed.");
    }

    // 通常のVoice State更新
    async fn voice_state_update(
        &self,
        ctx: Context,
        old: Option<VoiceState>,
        new: VoiceState,
    ) {
        let guild_id = new
            .guild_id
            .or_else(|| old.as_ref().and_then(|s| s.guild_id));

        let Some(guild_id) = guild_id else {
            eprintln!("[ERROR] Guild ID is unavailable");
            return;
        };

        let user_id = new.user_id;
        let old_channel = old.as_ref().and_then(|s| s.channel_id);
        let new_channel = new.channel_id;

        println!(
            "[VOICE] user={} old={:?} new={:?}",
            user_id, old_channel, new_channel
        );

        // ボイスチャンネルから完全に切断した場合
        if new_channel.is_none() {
            match ctx.http.get_member(guild_id, user_id).await {
                Ok(member) => {
                    if member.roles.contains(&self.session_role_id) {
                        match ctx.http.remove_member_role(
                            guild_id,
                            user_id,
                            self.session_role_id,
                            Some("Disconnected from voice"),
                        ).await {
                            Ok(_) => println!(
                                "[SESSION] Role removed from {}",
                                user_id
                            ),
                            Err(error) => eprintln!(
                                "[ERROR] Failed to remove role: {}",
                                error
                            ),
                        }
                    }
                }
                Err(error) => eprintln!(
                    "[ERROR] Failed to get member {}: {}",
                    user_id,
                    error
                ),
            }

            return;
        }

        // ロビーに入った場合
        if new_channel == Some(self.lobby_channel_id) {
            match ctx.http.get_member(guild_id, user_id).await {
                Ok(member) => {
                    if !member.roles.contains(&self.session_role_id) {
                        match ctx.http.add_member_role(
                            guild_id,
                            user_id,
                            self.session_role_id,
                            Some("Joined voice lobby"),
                        ).await {
                            Ok(_) => println!(
                                "[SESSION] Role granted to {}",
                                user_id
                            ),
                            Err(error) => eprintln!(
                                "[ERROR] Failed to grant role: {}",
                                error
                            ),
                        }
                    }
                }
                Err(error) => eprintln!(
                    "[ERROR] Failed to get member {}: {}",
                    user_id,
                    error
                ),
            }
        }
    }
}

#[tokio::main]
async fn main() {
    // .envを読み込む
    dotenv().ok();

    let token = env::var("DISCORD_TOKEN")
        .expect("DISCORD_TOKEN is missing from .env");

    let session_role_id = env::var("SESSION_ROLE_ID")
        .expect("SESSION_ROLE_ID is missing from .env")
        .parse::<u64>()
        .expect("SESSION_ROLE_ID must be a valid u64");

    let lobby_channel_id = env::var("LOBBY_CHANNEL_ID")
        .expect("LOBBY_CHANNEL_ID is missing from .env")
        .parse::<u64>()
        .expect("LOBBY_CHANNEL_ID must be a valid u64");

    let handler = Handler {
        session_role_id: RoleId::new(session_role_id),
        lobby_channel_id: ChannelId::new(lobby_channel_id),
    };

    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::DIRECT_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT
        | GatewayIntents::GUILD_VOICE_STATES
        | GatewayIntents::GUILD_MEMBERS;

    let mut client = Client::builder(&token, intents)
        .event_handler(handler)
        .await
        .expect("Err creating client");

    if let Err(why) = client.start().await {
        println!("Client error: {why:?}");
    }
}
