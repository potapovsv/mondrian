use anyhow::{Context, Result};
use clap::Parser;
use mondrian::{ConnectionConfig, QueryResult};
use mondrian_rolap::Connection;
use std::io::Read as _;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "mondrian",
    version,
    about = "Execute MDX queries against a Mondrian XML catalog"
)]
struct Args {
    #[arg(long, help = "MySQL/PostgreSQL connection URL")]
    database_url: String,
    #[arg(long, help = "Path to Mondrian schema XML")]
    catalog: PathBuf,
    #[arg(long, help = "Mondrian role defined in the catalog")]
    role: Option<String>,
    #[arg(long, conflicts_with = "file", help = "MDX query to execute")]
    mdx: Option<String>,
    #[arg(long, help = "Read MDX from this file")]
    file: Option<PathBuf>,
    #[arg(long, help = "Print the typed result as JSON")]
    json: bool,
    #[arg(long, help = "List cubes in the catalog")]
    list_cubes: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let mut config = ConnectionConfig::new(args.database_url, args.catalog);
    if let Some(role) = args.role {
        config = config.with_role(role);
    }
    let connection = Connection::connect(config)
        .await
        .context("cannot connect to Mondrian catalog")?;
    if args.list_cubes {
        for cube in connection.visible_cubes()? {
            println!("{cube}");
        }
        return Ok(());
    }
    let mdx = if let Some(mdx) = args.mdx {
        mdx
    } else if let Some(file) = args.file {
        std::fs::read_to_string(file).context("cannot read MDX file")?
    } else {
        let mut mdx = String::new();
        std::io::stdin()
            .read_to_string(&mut mdx)
            .context("cannot read MDX from stdin")?;
        mdx
    };
    if mdx.trim().is_empty() {
        anyhow::bail!("provide --mdx, --file or MDX on stdin");
    }
    let result = connection
        .execute(&mdx)
        .await
        .context("MDX execution failed")?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        print_result(&result);
    }
    Ok(())
}

fn print_result(result: &QueryResult) {
    if result.axes.len() == 2 {
        let columns = &result.axes[0];
        let rows = &result.axes[1];
        print!("");
        for position in &columns.positions {
            print!("\t{}", captions(position));
        }
        println!();
        for (row_index, row) in rows.positions.iter().enumerate() {
            print!("{}", captions(row));
            for column in 0..columns.positions.len() {
                let value = result
                    .cell(&[column, row_index])
                    .map(|cell| cell.formatted_value.as_str())
                    .unwrap_or("");
                print!("\t{value}");
            }
            println!();
        }
    } else {
        for cell in &result.cells {
            println!("{}\t{}", cell.ordinal, cell.formatted_value);
        }
    }
}

fn captions(position: &mondrian::Position) -> String {
    position
        .members
        .iter()
        .map(|member| member.caption.as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mondrian::{Axis, AxisOrdinal, Cell, Member, Position, ScalarValue};
    use std::collections::BTreeMap;

    #[test]
    fn prints_two_axis_result() {
        let member = |name: &str| Member {
            unique_name: name.into(),
            caption: name.into(),
            dimension: "Test".into(),
            hierarchy: "Test".into(),
            level: "Level".into(),
        };
        let result = QueryResult {
            axes: vec![
                Axis {
                    ordinal: AxisOrdinal::Columns,
                    positions: vec![Position {
                        members: vec![member("Measure")],
                    }],
                },
                Axis {
                    ordinal: AxisOrdinal::Rows,
                    positions: vec![Position {
                        members: vec![member("1997")],
                    }],
                },
            ],
            slicer: None,
            cells: vec![Cell {
                ordinal: 0,
                value: ScalarValue::Integer(1),
                formatted_value: "1".into(),
                properties: BTreeMap::new(),
            }],
        };
        print_result(&result);
    }
}
