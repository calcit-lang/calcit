#![no_std]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
  loop {}
}

#[no_mangle]
pub extern "C" fn math_sin(x: f64) -> f64 {
  libm::sin(x)
}

#[no_mangle]
pub extern "C" fn math_cos(x: f64) -> f64 {
  libm::cos(x)
}

#[no_mangle]
pub extern "C" fn math_pow(x: f64, y: f64) -> f64 {
  libm::pow(x, y)
}
