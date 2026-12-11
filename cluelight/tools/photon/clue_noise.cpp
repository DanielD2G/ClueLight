// Clue bitrate/smoothness test pattern, native host side.
//
// Full-screen noise that changes every pixel on every frame, so the encoder always works at its
// bitrate ceiling (the worst case for encode time, frame size and the network). Native
// replacement for ClueClient's bitrate-test.html: Chrome without vsync presents through a path
// Desktop Duplication only sees every few seconds, and with vsync it is stuck at 120 fps.
//
// Frames are paced by a high-resolution waitable timer at --fps (default 165) and presented with
// the flip model (tearing allowed), so the content rate is exact and independent of the
// virtual display refresh (660 Hz with Vibepollo's 4x mode).
//
// A frame counter is drawn as a 32-cell binary bar at the bottom, which lets a viewer check that
// no frame is repeated or skipped.
//
// Build (MSYS2 UCRT64): g++ -O2 -municode -mwindows clue_noise.cpp -o clue_noise.exe
//                        -ld3d11 -ldxgi -ld3dcompiler -lwinmm -static
// Usage: clue_noise.exe [--fps N] [--tearing] [--burst S]. Quit with Esc or Alt+F4.
// --burst S alternates S seconds of a frozen frame with S seconds of noise (a static menu
// followed by full motion), the case where the encoder overshoots its frame budget.
// By default frames are presented with vsync on the (660 Hz) display, composed by DWM: with
// tearing (independent flip) Desktop Duplication only sees ~50 of the 165 frames per second.
#include <windows.h>
#include <d3d11_1.h>
#include <d3dcompiler.h>
#include <dxgi1_5.h>

#include <cstdio>
#include <cstdlib>
#include <cwchar>

namespace {
  const char *SHADERS = R"(
cbuffer Frame : register(b0) { uint frame; uint3 pad; };
float4 vs(uint id : SV_VertexID) : SV_Position {
  float2 uv = float2((id << 1) & 2, id & 2);
  return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
uint hash(uint x) {
  x ^= x >> 16; x *= 0x7feb352dU; x ^= x >> 15; x *= 0x846ca68bU; x ^= x >> 16; return x;
}
float4 ps(float4 pos : SV_Position) : SV_Target {
  uint2 p = uint2(pos.xy);
  uint h = hash(p.x * 73856093U ^ p.y * 19349663U ^ frame * 83492791U);
  return float4((h & 255) / 255.0, ((h >> 8) & 255) / 255.0, ((h >> 16) & 255) / 255.0, 1);
}
)";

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

  ID3DBlob *compile(const char *entry, const char *target) {
    ID3DBlob *code = nullptr;
    ID3DBlob *errors = nullptr;
    if (FAILED(D3DCompile(SHADERS, strlen(SHADERS), nullptr, nullptr, nullptr, entry, target, 0, 0, &code, &errors))) {
      if (errors) {
        OutputDebugStringA((const char *) errors->GetBufferPointer());
      }
      return nullptr;
    }
    return code;
  }
}  // namespace

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE, PWSTR cmd, int) {
  double fps = 165.0;
  if (const wchar_t *arg = wcsstr(cmd, L"--fps")) {
    fps = _wtof(arg + 5);
    if (fps < 1 || fps > 1000) {
      fps = 165.0;
    }
  }

  double burst_s = 0;
  if (const wchar_t *arg = wcsstr(cmd, L"--burst")) {
    burst_s = _wtof(arg + 7);
  }

  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  timeBeginPeriod(1);

  WNDCLASSW wc {};
  wc.lpfnWndProc = wnd_proc;
  wc.hInstance = inst;
  wc.lpszClassName = L"ClueNoise";
  RegisterClassW(&wc);
  const int w = GetSystemMetrics(SM_CXSCREEN);
  const int h = GetSystemMetrics(SM_CYSCREEN);
  // One pixel short of the full screen: DWM then keeps composing the window instead of promoting
  // it to independent flip, where Desktop Duplication only sees a fraction of the frames.
  HWND hwnd = CreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, L"Clue noise", WS_POPUP, 0, 0, w, h - 1, nullptr, nullptr, inst, nullptr);
  ShowWindow(hwnd, SW_SHOW);

  ID3D11Device *device = nullptr;
  ID3D11DeviceContext *ctx = nullptr;
  if (FAILED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &ctx))) {
    return 1;
  }
  IDXGIDevice *dxgi_device = nullptr;
  IDXGIAdapter *adapter = nullptr;
  IDXGIFactory5 *factory = nullptr;
  device->QueryInterface(__uuidof(IDXGIDevice), (void **) &dxgi_device);
  dxgi_device->GetAdapter(&adapter);
  adapter->GetParent(__uuidof(IDXGIFactory5), (void **) &factory);
  BOOL tearing = FALSE;
  if (wcsstr(cmd, L"--tearing")) {
    factory->CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &tearing, sizeof(tearing));
  }

  DXGI_SWAP_CHAIN_DESC1 desc {};
  desc.Width = w;
  desc.Height = h - 1;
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

  ID3DBlob *vs_code = compile("vs", "vs_5_0");
  ID3DBlob *ps_code = compile("ps", "ps_5_0");
  if (!vs_code || !ps_code) {
    return 3;
  }
  ID3D11VertexShader *vs = nullptr;
  ID3D11PixelShader *ps = nullptr;
  device->CreateVertexShader(vs_code->GetBufferPointer(), vs_code->GetBufferSize(), nullptr, &vs);
  device->CreatePixelShader(ps_code->GetBufferPointer(), ps_code->GetBufferSize(), nullptr, &ps);

  D3D11_BUFFER_DESC cb_desc {};
  cb_desc.ByteWidth = 16;
  cb_desc.Usage = D3D11_USAGE_DEFAULT;
  cb_desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
  ID3D11Buffer *cb = nullptr;
  device->CreateBuffer(&cb_desc, nullptr, &cb);

  D3D11_VIEWPORT vp {0, 0, (float) w, (float) (h - 1), 0, 1};
  const UINT present_flags = tearing ? DXGI_PRESENT_ALLOW_TEARING : 0;

  HANDLE timer = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
  LARGE_INTEGER freq, start, now;
  QueryPerformanceFrequency(&freq);
  QueryPerformanceCounter(&start);
  const double period_s = 1.0 / fps;

  UINT frame = 0;
  // Achieved present rate, every 5 s, next to the executable (clue_noise.log).
  wchar_t log_path[MAX_PATH];
  GetModuleFileNameW(nullptr, log_path, MAX_PATH);
  wcscpy(wcsrchr(log_path, L'.'), L".log");
  FILE *log = _wfopen(log_path, L"w");
  LARGE_INTEGER stat_start;
  QueryPerformanceCounter(&stat_start);
  unsigned stat_frames = 0;
  const float black[4] = {0, 0, 0, 1};
  const float white[4] = {1, 1, 1, 1};
  MSG msg {};
  for (;;) {
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
      if (msg.message == WM_QUIT) {
        return 0;
      }
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }

    // Wait for this frame's slot on an absolute grid, so timer jitter never accumulates.
    const double target_s = (frame + 1) * period_s;
    for (;;) {
      QueryPerformanceCounter(&now);
      const double elapsed = double(now.QuadPart - start.QuadPart) / freq.QuadPart;
      const double remaining = target_s - elapsed;
      if (remaining <= 0) {
        break;
      }
      if (remaining > 0.0015) {
        LARGE_INTEGER due;
        due.QuadPart = -(LONGLONG) ((remaining - 0.001) * 1e7);
        SetWaitableTimerEx(timer, &due, 0, nullptr, nullptr, nullptr, 0);
        WaitForSingleObject(timer, INFINITE);
      } else {
        YieldProcessor();
      }
    }

    // In burst mode the noise seed freezes during the "static" half of each period.
    UINT seed = frame;
    if (burst_s > 0) {
      const UINT period_frames = (UINT) (burst_s * fps);
      if (period_frames > 0 && (frame / period_frames) % 2 == 0) {
        seed = (frame / period_frames) * period_frames;
      }
    }
    UINT cb_data[4] = {seed, 0, 0, 0};
    ctx->UpdateSubresource(cb, 0, nullptr, cb_data, 0, 0);
    ctx->OMSetRenderTargets(1, &rtv, nullptr);
    ctx->RSSetViewports(1, &vp);
    ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ctx->VSSetShader(vs, nullptr, 0);
    ctx->PSSetShader(ps, nullptr, 0);
    ctx->PSSetConstantBuffers(0, 1, &cb);
    ctx->Draw(3, 0);

    // Frame counter: 32 cells of 64x64 px along the bottom edge, white = 1.
    ID3D11DeviceContext1 *ctx1 = nullptr;
    if (SUCCEEDED(ctx->QueryInterface(__uuidof(ID3D11DeviceContext1), (void **) &ctx1))) {
      for (int bit = 0; bit < 32; bit++) {
        const D3D11_RECT cell {bit * 64, h - 65, bit * 64 + 64, h - 1};
        ctx1->ClearView(rtv, (frame >> bit) & 1 ? white : black, &cell, 1);
      }
      ctx1->Release();
    }

    swap->Present(tearing ? 0 : 1, present_flags);
    frame++;
    stat_frames++;
    QueryPerformanceCounter(&now);
    const double stat_s = double(now.QuadPart - stat_start.QuadPart) / freq.QuadPart;
    if (log && stat_s >= 5.0) {
      fprintf(log, "presented %.2f fps (target %.2f)\n", stat_frames / stat_s, fps);
      fflush(log);
      stat_start = now;
      stat_frames = 0;
    }

    // If we fell more than a frame behind (window moved, GPU stall), rebase instead of bursting.
    QueryPerformanceCounter(&now);
    if (double(now.QuadPart - start.QuadPart) / freq.QuadPart > (frame + 1) * period_s + period_s) {
      start = now;
      frame = 0;
    }
  }
}
