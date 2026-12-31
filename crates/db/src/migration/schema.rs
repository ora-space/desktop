use super::Migration;

mod schema_v0001;
mod schema_v0002;
mod schema_v0003;
mod schema_v0004;
mod schema_v0005;
mod schema_v0006;
mod schema_v0007;
mod schema_v0008;
mod schema_v0009;
mod schema_v0010;
mod schema_v0011;
mod schema_v0012;
mod schema_v0013;
mod schema_v0014;
mod schema_v0015;
mod schema_v0016;
mod schema_v0017;
mod schema_v0018;
mod schema_v0019;
mod schema_v0020;
mod schema_v0021;
mod schema_v0022;
mod schema_v0023;
mod schema_v0024;
mod schema_v0025;
mod schema_v0026;
mod schema_v0027;
mod schema_v0028;
mod schema_v0029;
mod schema_v0030;
mod schema_v0031;
mod schema_v0032;
mod schema_v0033;
mod schema_v0034;
mod schema_v0035;
mod schema_v0036;
mod schema_v0037;
mod schema_v0038;
mod schema_v0039;
mod schema_v0040;
mod schema_v0041;
mod schema_v0042;
mod schema_v0043;
mod schema_v0044;
mod schema_v0045;
mod schema_v0046;

/// Distribution-specific data initialization, separate from durable bootstrap bookkeeping.
/// Public builds ship no distribution data. Replacing this list cannot disable source seeding.
pub(super) const FIRST_INSTALL_SQL: &[&str] = &[];

/// Returns the ordered schema migrations shipped with the database crate.
pub(super) fn migrations() -> Vec<Migration> {
    vec![
        schema_v0001::migration(),
        schema_v0002::migration(),
        schema_v0003::migration(),
        schema_v0004::migration(),
        schema_v0005::migration(),
        schema_v0006::migration(),
        schema_v0007::migration(),
        schema_v0008::migration(),
        schema_v0009::migration(),
        schema_v0010::migration(),
        schema_v0011::migration(),
        schema_v0012::migration(),
        schema_v0013::migration(),
        schema_v0014::migration(),
        schema_v0015::migration(),
        schema_v0016::migration(),
        schema_v0017::migration(),
        schema_v0018::migration(),
        schema_v0019::migration(),
        schema_v0020::migration(),
        schema_v0021::migration(),
        schema_v0022::migration(),
        schema_v0023::migration(),
        schema_v0024::migration(),
        schema_v0025::migration(),
        schema_v0026::migration(),
        schema_v0027::migration(),
        schema_v0028::migration(),
        schema_v0029::migration(),
        schema_v0030::migration(),
        schema_v0031::migration(),
        schema_v0032::migration(),
        schema_v0033::migration(),
        schema_v0034::migration(),
        schema_v0035::migration(),
        schema_v0036::migration(),
        schema_v0037::migration(),
        schema_v0038::migration(),
        schema_v0039::migration(),
        schema_v0040::migration(),
        schema_v0041::migration(),
        schema_v0042::migration(),
        schema_v0043::migration(),
        schema_v0044::migration(),
        schema_v0045::migration(),
        schema_v0046::migration(),
    ]
}
