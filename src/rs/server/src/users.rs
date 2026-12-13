use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aws_lc_rs::{constant_time::verify_slices_are_equal, pbkdf2};
use bb8_postgres::tokio_postgres::{
	Client, GenericClient,
	types::{FromSql, Json, ToSql},
};
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::cardpool::Cardpool;
use crate::handlews::AsyncSocks;
use crate::starters::STARTERS;

#[derive(Clone, Copy, Debug, ToSql, FromSql)]
#[postgres(name = "userrole")]
pub enum UserRole {
	Codesmith,
	Mod,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, ToSql, FromSql)]
#[postgres(name = "leaderboard_category")]
pub enum Leaderboard {
	Wealth,
	Streak0,
	Streak1,
	Streak2,
	Streak3,
	Streak4,
	Streak5,
	Colosseum,
}

#[derive(Clone, Copy, Debug, ToSql, FromSql)]
#[postgres(name = "pbkdf2algo")]
pub enum HashAlgo {
	#[postgres(name = "SHA1")]
	Sha1,
	#[postgres(name = "SHA512")]
	Sha512,
}

impl From<HashAlgo> for pbkdf2::Algorithm {
	fn from(algo: HashAlgo) -> pbkdf2::Algorithm {
		match algo {
			HashAlgo::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
			HashAlgo::Sha512 => pbkdf2::PBKDF2_HMAC_SHA512,
		}
	}
}

#[derive(Serialize, Deserialize, Debug)]
pub struct OpenData {
	#[serde(default)]
	pub accountbound: Cardpool,
	#[serde(default)]
	pub ailosses: i32,
	#[serde(default)]
	pub aiwins: i32,
	#[serde(default)]
	pub daily: u8,
	#[serde(default)]
	pub dailydg: u8,
	#[serde(default)]
	pub dailymage: u8,
	#[serde(default)]
	pub decks: HashMap<String, String>,
	#[serde(default)]
	pub gold: i32,
	#[serde(default)]
	pub ocard: i16,
	#[serde(default)]
	pub oracle: u32,
	#[serde(default)]
	pub ostreak: u32,
	#[serde(default)]
	pub ostreakday: u32,
	#[serde(default)]
	pub ostreakday2: u32,
	#[serde(default)]
	pub pool: Cardpool,
	#[serde(default)]
	pub pvplosses: i32,
	#[serde(default)]
	pub pvpwins: i32,
	#[serde(default)]
	pub qecks: [String; 10],
	#[serde(default)]
	pub quests: HashMap<String, u8>,
	#[serde(default)]
	pub flags: HashSet<String>,
	#[serde(default)]
	#[serde(rename = "selectedDeck")]
	pub selecteddeck: String,
	#[serde(default)]
	pub streak: Vec<u16>,
	#[serde(default)]
	pub freepacks: Option<[u8; 3]>,
}

impl OpenData {
	pub fn new(e: usize) -> OpenData {
		let sid = STARTERS[(e - 1) as usize];
		let mut decks: HashMap<String, String> = Default::default();
		decks.insert(String::from("1"), String::from(sid.1));
		decks.insert(String::from("2"), String::from(sid.2));
		decks.insert(String::from("3"), String::from(sid.3));
		OpenData {
			accountbound: Cardpool::from(sid.0),
			oracle: 0,
			daily: 0,
			dailydg: 0,
			dailymage: 0,
			freepacks: Some([sid.4, sid.5, 1]),
			selecteddeck: String::from("1"),
			decks,
			qecks: [
				String::from("1"),
				String::from("2"),
				String::from("3"),
				String::from("4"),
				String::from("5"),
				String::from("6"),
				String::from("7"),
				String::from("8"),
				String::from("9"),
				String::from("10"),
			],
			ailosses: 0,
			aiwins: 0,
			pvplosses: 0,
			pvpwins: 0,
			gold: 0,
			ocard: 0,
			ostreak: 0,
			ostreakday: 0,
			ostreakday2: 0,
			flags: Default::default(),
			quests: Default::default(),
			pool: Default::default(),
			streak: Default::default(),
		}
	}
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LegacyData {
	pub pool: Cardpool,
	pub deck: String,
	pub electrum: i32,
	#[serde(default)]
	pub oracle: u32,
	#[serde(default)]
	pub fg: Option<u16>,
}

#[derive(Serialize)]
pub struct UserObject {
	pub name: String,
	#[serde(skip)]
	pub id: i64,
	pub auth: String,
	#[serde(skip)]
	pub salt: Vec<u8>,
	#[serde(skip)]
	pub iter: u32,
	#[serde(skip)]
	pub algo: HashAlgo,
	pub data: HashMap<String, OpenData>,
	pub legacy: HashMap<String, LegacyData>,
}

pub const HASH_ITER: u32 = 99999;
pub const HASH_ALGO: HashAlgo = HashAlgo::Sha512;

impl UserObject {
	pub fn initsalt(&mut self) {
		let mut saltbin = [0u8; 16];
		getrandom::fill(&mut saltbin).expect("Where, O entropy, is your sting?");
		self.salt = Vec::from(&saltbin[..]);
		self.iter = HASH_ITER;
		self.algo = HASH_ALGO;
	}
}

pub type User = Arc<Mutex<UserObject>>;

type UserRows = (i64, Vec<(i32, String, Json<serde_json::Value>)>);

async fn snapshot(user: &User) -> UserRows {
	let user = user.lock().await;
	let mut rows = Vec::with_capacity(user.data.len() + user.legacy.len());
	for (name, data) in user.data.iter() {
		if let Ok(data) = serde_json::to_value(data) {
			rows.push((1, name.clone(), Json(data)));
		}
	}
	for (name, data) in user.legacy.iter() {
		if let Ok(data) = serde_json::to_value(data) {
			rows.push((2, name.clone(), Json(data)));
		}
	}
	(user.id, rows)
}

async fn save_users(client: &Client, users: &[User]) -> bool {
	let Ok(stmt) = client
		.prepare("update user_data set data = $4 where user_id = $1 and type_id = $2 and name = $3")
		.await
	else {
		return false;
	};
	let mut snapshots = Vec::with_capacity(users.len());
	for user in users {
		snapshots.push(snapshot(user).await);
	}
	let stmt = &stmt;
	join_all(snapshots.iter().flat_map(|(id, rows)| {
		rows.iter().map(move |(type_id, name, data)| {
			client.execute_raw(stmt, [id as &(dyn ToSql + Sync), type_id, name, data])
		})
	}))
	.await
	.iter()
	.all(Result::is_ok)
}

#[derive(Default)]
pub struct Users(HashMap<String, (AtomicBool, AtomicUsize, User)>, u64);

impl Users {
	pub async fn load_data<GC>(
		client: &GC,
		userid: i64,
	) -> Option<(HashMap<String, OpenData>, HashMap<String, LegacyData>)>
	where
		GC: GenericClient,
	{
		if let Ok(urows) =
			client.query("select name, type_id, data from user_data where user_id = $1", &[&userid]).await
		{
			let mut data = HashMap::new();
			let mut legacy = HashMap::new();
			for urow in urows {
				let name = urow.get::<usize, String>(0);
				let type_id = urow.get::<usize, i32>(1);
				if type_id == 1 {
					match urow.try_get::<usize, Json<OpenData>>(2) {
						Ok(Json(userdata)) => data.insert(name, userdata),
						Err(err) => panic!("Invalid json for user {} {} {}", userid, name, err),
					};
				} else {
					match urow.try_get::<usize, Json<LegacyData>>(2) {
						Ok(Json(userdata)) => legacy.insert(name, userdata),
						Err(err) => panic!("Invalid json for legacy {} {} {}", userid, name, err),
					};
				}
			}
			Some((data, legacy))
		} else {
			None
		}
	}

	pub async fn load_with_auth<GC>(
		users: &RwLock<Users>,
		client: &GC,
		name: &str,
		auth: &str,
		sockid: NonZeroUsize,
	) -> Option<(User, i64)>
	where
		GC: GenericClient,
	{
		loop {
			let (cached, generation) = {
				let rusers = users.read().await;
				(rusers.0.get(name).map(|(_, _, u)| u.clone()), rusers.1)
			};
			if let Some(u) = cached {
				let userid = {
					let user = u.lock().await;
					if verify_slices_are_equal(user.auth.as_bytes(), auth.as_bytes()) != Ok(()) {
						return None;
					}
					user.id
				};
				if let Some((gc, usersockid, cur)) = users.read().await.0.get(name)
					&& Arc::ptr_eq(cur, &u)
				{
					gc.store(false, Ordering::Release);
					usersockid.store(sockid.get(), Ordering::Release);
					return Some((u, userid));
				}
				continue;
			}

			// split up loading user data to reduce processing time of spamming failed logins
			let row = client
				.query_one("select id, auth, salt, iter, algo from users where name = $1", &[&name])
				.await
				.ok()?;
			let userauth = row.get::<usize, &str>(1);
			if verify_slices_are_equal(userauth.as_bytes(), auth.as_bytes()) != Ok(()) {
				return None;
			}
			let userid = row.get::<usize, i64>(0);
			let (data, legacy) = Users::load_data(client, userid).await?;
			let mut wusers = users.write().await;
			if wusers.1 != generation || wusers.0.contains_key(name) {
				continue;
			}
			let userarc = Arc::new(Mutex::new(UserObject {
				name: String::from(name),
				id: userid,
				auth: row.get::<usize, String>(1),
				salt: row.get::<usize, Vec<u8>>(2),
				iter: row.get::<usize, i32>(3) as u32,
				algo: row.get::<usize, HashAlgo>(4),
				data,
				legacy,
			}));
			wusers.insert(String::from(name), sockid.get(), userarc.clone());
			return Some((userarc, userid));
		}
	}

	pub async fn load<GC>(users: &RwLock<Users>, client: &GC, name: &str) -> Option<User>
	where
		GC: GenericClient,
	{
		loop {
			let generation = {
				let rusers = users.read().await;
				if let Some((gc, _, user)) = rusers.0.get(name) {
					gc.store(false, Ordering::Release);
					return Some(user.clone());
				}
				rusers.1
			};
			let row = client
				.query_opt(
					"select u.id, u.auth, u.salt, u.iter, u.algo from users u where u.name = $1",
					&[&name],
				)
				.await
				.expect("Connection failed while loading user")?;
			let userid = row.get::<usize, i64>(0);
			let (data, legacy) = Users::load_data(client, userid).await?;
			let mut wusers = users.write().await;
			if let Some((gc, _, user)) = wusers.0.get(name) {
				gc.store(false, Ordering::Release);
				return Some(user.clone());
			}
			if wusers.1 != generation {
				continue;
			}
			let userarc = Arc::new(Mutex::new(UserObject {
				name: String::from(name),
				id: userid,
				auth: row.get::<usize, String>(1),
				salt: row.get::<usize, Vec<u8>>(2),
				iter: row.get::<usize, i32>(3) as u32,
				algo: row.get::<usize, HashAlgo>(4),
				data,
				legacy,
			}));
			wusers.insert(String::from(name), 0, userarc.clone());
			return Some(userarc);
		}
	}

	pub fn get(&self, name: &str) -> Option<(NonZeroUsize, User)> {
		self.0.get(name).and_then(|(_, sockid, user)| {
			NonZeroUsize::new(sockid.load(Ordering::Acquire)).map(|sockid| (sockid, user.clone()))
		})
	}

	pub fn get_sockid(&self, name: &str) -> Option<NonZeroUsize> {
		self.0.get(name).and_then(|(_, sockid, _)| NonZeroUsize::new(sockid.load(Ordering::Acquire)))
	}

	pub fn iter_name_sockid(&self) -> impl Iterator<Item = (&str, NonZeroUsize)> {
		return self.0.iter().filter_map(|(name, (_, sockid, _))| {
			NonZeroUsize::new(sockid.load(Ordering::Acquire)).map(|sockid| (name.as_str(), sockid))
		});
	}

	pub fn set_sockid(&self, name: &str, sockid: usize) {
		if let Some((_, usersockid, _)) = self.0.get(name) {
			usersockid.store(sockid, Ordering::Release);
		}
	}

	pub fn insert(&mut self, name: String, sockid: usize, user: User) {
		self.0.insert(name, (AtomicBool::new(false), AtomicUsize::new(sockid), user));
	}

	pub fn get_or_insert(&mut self, name: String, sockid: usize, user: User) -> User {
		self.0
			.entry(name)
			.or_insert_with(|| (AtomicBool::new(false), AtomicUsize::new(sockid), user))
			.2
			.clone()
	}

	pub fn remove(&mut self, name: &str) {
		if self.0.remove(name).is_some() {
			self.1 += 1;
		}
	}

	pub async fn evict(&mut self, client: &Client, name: &str) {
		if let Some((_, _, user)) = self.0.remove(name) {
			self.1 += 1;
			save_users(client, &[user]).await;
		}
	}

	pub async fn saveall(users: &RwLock<Users>, client: &Client) -> bool {
		let all = users.read().await.0.values().map(|(_, _, user)| user.clone()).collect::<Vec<_>>();
		save_users(client, &all).await
	}

	pub async fn store(users: &RwLock<Users>, client: &Client, socks: &AsyncSocks) {
		if Users::saveall(users, client).await {
			let mut wusers = users.write().await;
			let mut evicted = Vec::new();
			{
				let rsocks = socks.read().await;
				wusers.0.retain(|_, (gc, sockid, user)| {
					let keep = NonZeroUsize::new(sockid.load(Ordering::Acquire))
						.map(|id| rsocks.contains_key(&id))
						.unwrap_or(false)
						|| gc.swap(false, Ordering::AcqRel);
					if !keep {
						evicted.push(user.clone());
					}
					keep
				});
			}
			if !evicted.is_empty() {
				wusers.1 += 1;
				save_users(client, &evicted).await;
			}
		}
	}
}
