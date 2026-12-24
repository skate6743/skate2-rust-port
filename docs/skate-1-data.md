# Skate 1 data

A PC port addition: the Downloadable Content screen's **Link Skate 1 Data** takes the player's own
Skate 1 (Xbox 360), either the disc image or an extracted folder's `default.xex`. Its city, San Van,
then loads as a world in San Vanelona's place, as a linked Skate 3 district does. Nothing of the disc
is copied: the image is read in place, and `config.json`'s `skate1_data` holds its path. It needs no
Skate 3 data, and either can be linked without the other.

| Part | Where |
| --- | --- |
| The city as a Skate 2 world stream | `crates/skate2-formats/src/skate1_stream.rs` |
| Places, games, linking | `crates/skate2-core/src/skate1/skate1.rs` |
| World materials | `crates/skate2-core/src/skate1/materials.rs` |
| Who walks and drives where | `crates/skate2-core/src/skate1/population.rs` |
| The pedestrians' ground | `crates/skate2-core/src/living_world/navigation/living_world_nav_skate1.rs` |
| World programs | `apps/skate2-pc/src/gpu_renderer/{skate1_shading.rs,skate1_material.wgsl}` |
| The Downloadable Content row and picker | `apps/skate2-pc/src/skate1_link.rs` |

## What it adds

- 34 challenge map teleports: the 22 `Z_` spots of `BAM.loc`, the subway stations and the skate
  shops.
- The online Map Pool's **Skate 1**: a free skate over the whole city ("All of San Van"), one at
  each `Z_` spot, the 26 Spot Battles of Skate 1's Party Play and its 9 online games of
  S.K.A.T.E.
- The Spot Battles and the games of S.K.A.T.E. in this game's Party Play.
- Pedestrians and traffic in the career and in the main menu's Freeskate, whose two settings scale
  them. Party Play and online games have none, as in Skate 2's city.

Only players who linked Skate 1 list its places, so a server offers one when every player in the
lobby can load it, as with a linked Skate 3 district's.

## Spot Battles

A battle is Skate 1's `ownthespot_multi_offline` record: its attempt and observer locators, visual
indicators, scoring volumes, time limit and round count. The map outline comes from its
`ownthespot_online` twin, the one with the same attempt locator. The battle joins the challenge
system as a copy of a Skate 2 online Spot Battle with those fields replaced, so Skate 2's own state
graph runs it.

The rules are the ones Skate 3 Community Edition gives Skate 1's battles, which are Skate 3's
(`challenge::script_fixes`):

- a run scores every line landed in the spot, added up;
- every run, the last included, has 2 seconds after its timer ends, for a line in progress;
- three rounds, with the record's own time limit.

## S.K.A.T.E.

A game is Skate 1's `skate_online` record. It joins the challenge system as a copy of a Skate 2
online game of S.K.A.T.E., so Skate 2's rules, letters and messages apply. Skate 3 Community Edition
has no Skate 1 games of S.K.A.T.E.

- The attempt and waiting locators, spot volumes, boundary, visual indicators and turn time
  (`UserAttemptTimeOut`: 12 seconds, 15 at one spot) are the record's.
- Both games count a trick only from a player who has been in every spot volume during the turn.
- Skate 2 takes a turn live when its player leaves the start volume, or after 5 seconds. Skate 1 has
  no start volume: it holds its player for a second, 6 to 14 m from the spot, then starts the clock
  and takes every entry into a spot volume from there on (`wait_to_enter_spot_volume`,
  `wait_to_enter_spot2`). In the port the player can move as soon as they are placed, so a turn goes
  live after that second or as its player enters a spot volume, which counts that volume
  (`challenge::script_fixes::SKATE1_SOURCE`). For this, Skate 2's `wait_for_leader` and
  `wait_for_follower` states take the trigger entries of its live states as well
  (`SKATE1_WAITING_HANDLERS`); without them an entry before the turn is live is lost, and no trick
  counts until the player leaves the spot and comes back. A player already in the spot as the wait
  begins counts too.
- The scoreboard names the spot, as in this game's own games. Skate 1's titles are text rather than
  string ids (`MissionTitle::Literal`).
- The volumes and locators are not in the city's stream but in an arena for each game
  (`data\content\missions`), which Skate 1 loads with it. The port serves each arena in the city cell
  it stands in, so no challenge hull is loaded.

## Keys

| Place | Key |
| --- | --- |
| All of San Van | `StringHash64("skate3-native/whole_sanvanelonaskate1")` |
| Free skate at a spot | `StringHash64("skate3-native/skate1_free_<z_ locator>")` |
| Spot Battle | `StringHash64("skate2-native/skate1_<name>")` |
| S.K.A.T.E. | `StringHash64("skate2-native/skate1_<name>_2")` |

The free skates' keys are Community Edition's own, so its players and this game's meet in them. The
battles' are not: Community Edition runs them on Skate 3's script and this game on Skate 2's, whose
messages differ. The first 0.3.9 builds had the S.K.A.T.E. keys without `_2` and did not take a spot
entry before a turn is live. Every player's game runs the script, so the two must not share a game;
with different keys the server never puts them in one.

## The stream

Skate 1 streams its city from one file set (`BAM.xst`, `.xsm`, `.xss`, `.xsf`, table version 2).
A collection holds simulation, model and texture arenas together, each a `RefPack` blob. Skate 2
streams three sets (`_Sim`, `_Pres`, `_Tex`, version 3) with a file for each collection. The port
answers for the three sets under the world name `SanVanSkate1` and makes each file when it is read.

- The tables do not say where each arena is. A disc's first link reads the 37,130 block headers of
  the 2 GB stream in order, about 20 seconds on a hard disk, and keeps the result (0.7 MB of offsets)
  in `skate1_index.bin` beside `config.json`. The file holds a checksum of the disc's tables; one
  that is missing, damaged or another disc's is made again.
- 430 cells on Skate 2's 200 m grid, high and low detail; `data\stream\BAM.xml` names the
  collections each tile selects.
- A model arena also carries collision, so it is served twice: whole in `_Pres`, and its first
  resource alone in `_Sim`.
- The served collections have `skate1_` in their names. Skate 2's city has cells at the same
  centres, and a collection's ID is its name's hash.
- Collision mesh headers and instance records have the same fields as Skate 2's in another order.
- A collision mesh whose tree has no nodes (136 of 1,094) holds an uninitialised node pointer, which
  the port replaces with the end of the tree's header.
- 42 of the city's 2.7 million collision triangles have no area. Skate 3's triangle constructor
  refuses such a triangle, so its physics leave them out (`static_ground_export::with_area`).
- Trigger volumes are in the arena twice: as trigger records, which are Skate 2's, and as an
  instance list of type `0x46DB86E5`. The list is left out, as its boxes would stand solid.
- The instances of a location that is still locked in Skate 1's career are left out.

The loose models (`DIST_skybox`, `DIST_ProxyWorld` and their textures) take the same conversion.

## Pedestrians and traffic

The city streams what its people and cars need, in its simulation arenas:

| Record | Contents | Read as |
| --- | --- | --- |
| `0x00EB0012` | 231 ground tiles of 128 m: 33 by 33 points, 2,048 triangle cells and a cost for each | A MeshStore tile of the linked games' kind |
| `0x00EB0013` | 91 road records: 125 junctions and 640 roads | Skate 2's own record |
| `0x00EB000F`, layers 2 to 5 | 1,304 painted squares of 128 m | Skate 2's own record, in slots of its own |

- A cell's cost has Skate 2's scale: 0 where people walk, 0.5 on the road, 1 closed. All 24,832
  border edges between two tiles meet, so paths cross from tile to tile.
- Layers 2 and 5 name a census, whose collection of `livingworld_census` in Skate 1's database holds
  how many people or cars there are to be at a point (for people 60 in the Financial district, 35 in
  the Suburbs, none at the Parkade). Layers 3 and 4 name the classes they are drawn from
  (`livingworld_categorygroups`). The regions are numbers of Skate 1's own palette.
- The settings scale those numbers as they do Skate 2's. At most 12 people and 15 cars are out at once in
  either city, so a setting shows where its share of the census is under that.
- The people and cars are Skate 2's. A class it has not is left out and the others keep their
  shares: `ped_class_granny`, `vehicle_class_commercial` and one more. `vehicle_class_taxi_sedan` is
  Skate 2's `vehicle_class_taxi`.
- The ground tiles lie up to a few metres off the city's collision: at 1 in 25 cells by over 0.35 m,
  at 1 in 100 beyond the reach of Skate 2's ground line (1.6 m up, 2 m down), under which a
  pedestrian would sink. Skate 1's own rules apply in its city: a pedestrian stands on the surface
  nearest the tile's height on a vertical line of 15 m each way, stays at its height without one
  (`Pedestrian::Hack_ForcePositionToGroundPlane`, `Manager::ValidateYWithPhysicsLineTest`), and is on
  a cell at any height (`MeshStore::GetMeshCell`).
- 2,484 painted squares and 44 road records have the ids of San Vanelona's, whose records are others.
  The served ids of the three kinds of record are changed, so the two cities never stand for each
  other while one replaces the other.
- Skate 2 has room for 144 roads. The tiles on both sides of a border in the Financial district hold
  169, so the road stores have four times the room while a game is linked, as the streaming tables
  do.

## Materials

A world material is named `model_` and a `material_model` collection of Skate 1's database, which
gives its effect, draw order and constants. Skate 2 has a class of that name with other contents, so
the port binds these under a class of its own and gives the effects manifest names with `skate1_`
before them.

Texture IDs use every bit. Skate 2 keeps bit 0 for a low-resolution copy, so Skate 1's textures have
an ID space of their own in the shader texture table.

One WGSL program covers the 38 effects, with constants selecting what each does:

- The lightmap is one channel of its texture, averaged over four taps, then looked up in a 32-step
  colour ramp and scaled. The sun's shadow lowers the lightmap value before the ramp.
- Normal maps add a lift from a fixed direction, faded in by the lightmap.
- Highlights use the one sun direction the city was lit for, which the port also uses for its
  shadows there.
- Fog and the constants are the original's. The programs work in display-space colour, which the
  original multiplies by an exposure of 0.89 to 1.31 and writes as it is. The port gives the city
  Skate 2's picture instead, as it does a Skate 3 district: a colour's square, its light, goes
  through Skate 2's exposure and tone curve, so bright colours no longer clip.
- Skate 2's auto-exposure, bloom and colour cube run over the picture. The exposure keeps to 0.4 to
  1.05: the characters, whose programs are Skate 2's, stand in full sun everywhere, as the
  original's do, and burn out at the 2.0 San Vanelona goes up to. Skate 1's nine colour cubes
  (`data\colourcubes`, chosen by the region painted under the camera) are not used.
- A reflection map need not be a cube: `megapark_cubemap` is a flat 1024x256 picture, and the traffic
  lights', an arrow's and a trailer's are flat too. The original's cube fetch reads the same picture
  for every face, and so does the port.
- Past the streamed cells the far city (`DIST_ProxyWorld`) is drawn, cut away within 500 m of the
  camera's tile.

Not reproduced: the stencil bit some effects write, the bloom strength the original keeps in the
scene's alpha, its auto-exposure and its colour cubes.

## Differences from Skate 2's city

- It has no security guards: neither the painted no-skate zones nor the guards' patrols are read.
- Of the WorldPainter's layers only the population's four are read.
- It has no `render_locations` record. `EnvironmentLighting::with_skate1_city` stands in for one.

## Tests

Four tests are ignored by default, as they need `SKATE1_DATA` (a disc image or folder):

- `skate1_stream::tests::every_arena_of_the_disc_is_served` (`skate2-formats`) converts every arena
  for each file it is served in, and counts the ground tiles, road records and painted squares.
- `the_citys_ground_is_one_mesh` (`skate2-core`) reads every ground tile and links them.
- `skate1::population::tests::the_citys_regions_have_the_originals_census` (`skate2-core`) checks the
  numbers and classes of the painted regions.
- `skate1::tests::the_games_join_the_challenge_system` (`skate2-core`) also needs `SKATE2_GAME_ROOT`.
  It joins every battle and game of S.K.A.T.E. to Skate 2's challenge system and checks their fields
  and spawn points.
