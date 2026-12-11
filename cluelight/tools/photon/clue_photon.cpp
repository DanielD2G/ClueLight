// Clue photon test, native host side.
//
// Native counterpart of ClueClient/tools/host/gamepad-photon.html: a borderless full-screen
// window that is black, with a square at the top left that turns white while button A is held
// on any XInput controller. ClueClient's photon test reads the square back from the stream.
//
// Unlike the browser page (Gamepad API sampling plus the rAF/compositor pipeline), this polls
// XInput about once per millisecond and presents a new frame (flip model, tearing allowed) as
// soon as the button state changes, so button -> frame measures the host's input and video path
// rather than Chrome's.
//
// Build (MSYS2 UCRT64): g++ -O2 -municode -mwindows clue_photon.cpp -o clue_photon.exe
//                        -ld3d11 -ldxgi -lxinput -lwinmm
// Quit with Esc or Alt+F4.
#include <windows.h>
#include <d3d11_1.h>
#include <dxgi1_5.h>
#include <xinput.h>

namespace {
  constexpr int SQUARE_PX = 900;  // Physical pixels; larger than the page's 256 CSS px at 300 %.

  bool button_a_down() {
    for (DWORD i = 0; i < XUSER_MAX_COUNT; i++) {
      XINPUT_STATE state {};
      if (XInputGetState(i, &state) == ERROR_SUCCESS && (state.Gamepad.wButtons & XINPUT_GAMEPAD_A)) {
        return true;
      }
    }
    return false;
  }

  LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
      case WM_KEYDOWN:
        if (wp == VK_ESCAPE) {
          PostQuitMessage(0);
        }
        return 0;
      case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
      case WM_SETCURSOR:
        SetCursor(nullptr);
        return TRUE;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
  }
}  // namespace

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE, PWSTR, int) {
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  timeBeginPeriod(1);

  WNDCLASSW wc {};
  wc.lpfnWndProc = wnd_proc;
  wc.hInstance = inst;
  wc.lpszClassName = L"CluePhoton";
  RegisterClassW(&wc);

  const int w = GetSystemMetrics(SM_CXSCREEN);
  const int h = GetSystemMetrics(SM_CYSCREEN);
  HWND hwnd = CreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"Clue photon (native)", WS_POPUP,
                              0, 0, w, h, nullptr, nullptr, inst, nullptr);
  ShowWindow(hwnd, SW_SHOW);

  ID3D11Device *device = nullptr;
  ID3D11DeviceContext *ctx = nullptr;
  if (FAILED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0,
                               D3D11_SDK_VERSION, &device, nullptr, &ctx))) {
    return 1;
  }
  ID3D11DeviceContext1 *ctx1 = nullptr;
  ctx->QueryInterface(__uuidof(ID3D11DeviceContext1), (void **) &ctx1);

  IDXGIDevice *dxgi_device = nullptr;
  IDXGIAdapter *adapter = nullptr;
  IDXGIFactory5 *factory = nullptr;
  device->QueryInterface(__uuidof(IDXGIDevice), (void **) &dxgi_device);
  dxgi_device->GetAdapter(&adapter);
  adapter->GetParent(__uuidof(IDXGIFactory5), (void **) &factory);

  BOOL tearing = FALSE;
  factory->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &tearing, sizeof(tearing));

  DXGI_SWAP_CHAIN_DESC1 desc {};
  desc.Width = w;
  desc.Height = h;
  desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
  desc.SampleDesc.Count = 1;
  desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
  desc.BufferCount = 2;
  desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
  desc.Flags = tearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0;
  IDXGISwapChain1 *swap = nullptr;
  if (FAILED(factory->CreateSwapChainForHwnd(device, hwnd, &desc, nullptr, nullptr, &swap))) {
    return 2;
  }
  factory->MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

  ID3D11Texture2D *back = nullptr;
  ID3D11RenderTargetView *rtv = nullptr;
  swap->GetBuffer(0, __uuidof(ID3D11Texture2D), (void **) &back);
  device->CreateRenderTargetView(back, nullptr, &rtv);

  const float black[4] = {0, 0, 0, 1};
  const float white[4] = {1, 1, 1, 1};
  const D3D11_RECT square {0, 0, SQUARE_PX, SQUARE_PX};
  const UINT present_flags = tearing ? DXGI_PRESENT_ALLOW_TEARING : 0;

  bool last = false;
  bool first = true;
  DWORD last_present = 0;
  MSG msg {};
  for (;;) {
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
      if (msg.message == WM_QUIT) {
        return 0;
      }
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }

    const bool down = button_a_down();
    const DWORD now = timeGetTime();
    // Present on every change, and at least every 100 ms so capture keeps seeing the window.
    if (first || down != last || now - last_present >= 100) {
      ctx->OMSetRenderTargets(1, &rtv, nullptr);
      ctx->ClearRenderTargetView(rtv, black);
      if (down) {
        ctx1->ClearView(rtv, white, &square, 1);
      }
      swap->Present(0, present_flags);
      last = down;
      first = false;
      last_present = now;
    }
    Sleep(1);
  }
}
