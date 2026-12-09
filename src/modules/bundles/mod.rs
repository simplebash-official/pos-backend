//! Bundles: shop-wide saved lists of products and quantities that a cashier loads into a sale.
//! A bundle holds no prices; the till reads the live price and stock when it loads one.

pub mod model;
mod repository;
pub mod routes;
mod service;
