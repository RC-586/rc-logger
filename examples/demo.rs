use rc_logger::*;

fn main() -> std::io::Result<()> {
    logger_init("demo.log", true)?;
    logger_set_level(Level::Trace);

    log_trace!("entering main");
    let (x, name, list) = (42, "Ada", vec![1, 2, 3]);
    log_debug!("x = {x}, name = {name}, list = {list:?}");
    log_info!("server started");
    log_warn!("disk at {}%", 91);
    log_error!("connection lost");
    log_fatal!("giving up");
    log!(Level::Info, "level is {:?}", logger_get_level());
    Ok(())
}
