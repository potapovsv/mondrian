use clap::Parser;
use mondrian_test_support::{FoodMartLoadOptions, FoodMartLoader, foodmart_data_zip_path};
use sqlx::mysql::MySqlPoolOptions;
use std::error::Error;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(about = "Load the bundled FoodMart dataset into an existing MySQL database")]
struct Arguments {
    #[arg(long, value_name = "MYSQL_URL")]
    database_url: String,
    #[arg(long, value_name = "PATH")]
    zip: Option<PathBuf>,
    #[arg(long)]
    drop_existing: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments = Arguments::parse();
    let zip = arguments.zip.unwrap_or_else(foodmart_data_zip_path);
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&arguments.database_url)
        .await?;
    let options = FoodMartLoadOptions {
        drop_existing: arguments.drop_existing,
        ..FoodMartLoadOptions::default()
    };
    let report = FoodMartLoader::new(&pool)
        .with_options(options)
        .load_zip(&zip)
        .await?;
    println!(
        "Loaded {} FoodMart rows into {} tables using {} batches",
        report.rows_inserted, report.tables, report.batches_executed
    );
    pool.close().await;
    Ok(())
}
