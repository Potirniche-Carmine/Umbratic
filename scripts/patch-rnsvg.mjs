import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const svgDir = path.join(root, 'node_modules', 'react-native-svg', 'windows', 'RNSVG');

if (!fs.existsSync(svgDir)) {
  process.exit(0);
}

const MARKER = '// umbratic-hidpi-svg';

function patchFile(filePath, apply) {
  const original = fs.readFileSync(filePath, 'utf8');
  if (original.includes(MARKER)) return false;
  const eol = original.includes('\r\n') ? '\r\n' : '\n';
  const normalized = original.replace(/\r\n/g, '\n');
  const next = apply(normalized);
  if (next === normalized) {
    throw new Error(`Expected patch target not found in ${filePath}`);
  }
  fs.writeFileSync(filePath, next.replace(/\n/g, eol));
  return true;
}

const headerChanged = patchFile(path.join(svgDir, 'SvgView.h'), source => {
  let out = source;
  const loadedTarget = '  void Panel_Unloaded(winrt::Windows::Foundation::IInspectable const &sender, xaml::RoutedEventArgs const &args);';
  if (!out.includes(loadedTarget)) throw new Error('SvgView.h: Panel_Unloaded signature changed');
  out = out.replace(
    loadedTarget,
    `${loadedTarget}\n  ${MARKER}\n  void Panel_SizeChanged(winrt::Windows::Foundation::IInspectable const &sender, xaml::SizeChangedEventArgs const &args);\n  void XamlRoot_Changed(xaml::XamlRoot const &sender, xaml::XamlRootChangedEventArgs const &args);`,
  );

  const revokerTarget = '  xaml::FrameworkElement::Unloaded_revoker m_panelUnloadedRevoker{};';
  if (!out.includes(revokerTarget)) throw new Error('SvgView.h: Unloaded_revoker field changed');
  out = out.replace(
    revokerTarget,
    `${revokerTarget}\n  xaml::FrameworkElement::SizeChanged_revoker m_sizeChangedRevoker{};\n  xaml::XamlRoot::Changed_revoker m_xamlRootChangedRevoker{};\n  float m_lastWidth{0.0f};\n  float m_lastHeight{0.0f};\n  float m_lastScale{0.0f};`,
  );
  return out;
});

const sourceChanged = patchFile(path.join(svgDir, 'SvgView.cpp'), source => {
  let out = source;

  const includeTarget = '#include <d3d11_4.h>';
  if (!out.includes(includeTarget)) throw new Error('SvgView.cpp: d3d11_4 include changed');
  out = out.replace(includeTarget, `${includeTarget}\n#include <algorithm>\n#include <cmath>\n${MARKER}`);

  const ctorTarget = '  m_panelUnloadedRevoker = Unloaded(winrt::auto_revoke, {get_weak(), &SvgView::Panel_Unloaded});';
  if (!out.includes(ctorTarget)) throw new Error('SvgView.cpp: constructor revokers changed');
  out = out.replace(
    ctorTarget,
    `${ctorTarget}\n  m_sizeChangedRevoker = SizeChanged(winrt::auto_revoke, {get_weak(), &SvgView::Panel_SizeChanged});`,
  );

  const parentTarget = '    m_panelUnloadedRevoker.revoke();';
  if (!out.includes(parentTarget)) throw new Error('SvgView.cpp: SvgParent revoke changed');
  out = out.replace(
    parentTarget,
    `${parentTarget}\n    m_sizeChangedRevoker.revoke();\n    m_xamlRootChangedRevoker.revoke();`,
  );

  const loadedTarget = `void SvgView::Panel_Loaded(IInspectable const &sender, xaml::RoutedEventArgs const & ) {
  if (auto const &svgView{sender.try_as<RNSVG::SvgView>()}) { 
    if (!m_loaded) { 
      m_loaded = true; 
      svgView.CreateResources();
    }
  }
}`;
  if (!out.includes(loadedTarget)) throw new Error('SvgView.cpp: Panel_Loaded body changed');
  out = out.replace(
    loadedTarget,
    `void SvgView::Panel_Loaded(IInspectable const &sender, xaml::RoutedEventArgs const & ) {
  if (auto const &svgView{sender.try_as<RNSVG::SvgView>()}) {
    if (!m_loaded) {
      m_loaded = true;
      if (!m_parent) {
        if (auto const root = XamlRoot()) {
          m_xamlRootChangedRevoker = root.Changed(winrt::auto_revoke, {get_weak(), &SvgView::XamlRoot_Changed});
        }
      }
      svgView.CreateResources();
    }
  }
}

void SvgView::Panel_SizeChanged(IInspectable const &, xaml::SizeChangedEventArgs const &) {
  if (!m_loaded || m_parent) {
    return;
  }
  float const width = static_cast<float>(ActualWidth());
  float const height = static_cast<float>(ActualHeight());
  if (width > 0.0f && height > 0.0f && (width != m_lastWidth || height != m_lastHeight)) {
    Invalidate();
  }
}

void SvgView::XamlRoot_Changed(xaml::XamlRoot const &sender, xaml::XamlRootChangedEventArgs const &) {
  if (!m_loaded || m_parent) {
    return;
  }
  float const scale = (std::max)(1.0f, static_cast<float>(sender.RasterizationScale()));
  if (scale != m_lastScale) {
    Invalidate();
  }
}`,
  );

  const stretchTarget = '  m_image.Stretch(xaml::Media::Stretch::UniformToFill);';
  if (!out.includes(stretchTarget)) throw new Error('SvgView.cpp: CreateResources Stretch changed');
  out = out.replace(stretchTarget, '  m_image.Stretch(xaml::Media::Stretch::Fill);');

  const unloadTarget = 'void SvgView::Unload() {\n  m_reactContext = nullptr;';
  if (!out.includes(unloadTarget)) throw new Error('SvgView.cpp: Unload changed');
  out = out.replace(
    unloadTarget,
    'void SvgView::Unload() {\n  m_sizeChangedRevoker.revoke();\n  m_xamlRootChangedRevoker.revoke();\n  m_reactContext = nullptr;',
  );

  const invalidateTarget = `  xaml::Media::Imaging::SurfaceImageSource surfaceImageSource(
      static_cast<int32_t>(size.Width), static_cast<int32_t>(size.Height));
  com_ptr<ISurfaceImageSourceNativeWithD2D> sisNativeWithD2D{surfaceImageSource.as<ISurfaceImageSourceNativeWithD2D>()};

  // Associate the Direct2D device with the SurfaceImageSource.
  com_ptr<ID2D1Device> device{get_self<D2DDevice>(Device())->Get()};
  sisNativeWithD2D->SetDevice(device.get());

  com_ptr<IDXGISurface> dxgiSurface;

  // RECT is a LTRB rect, but since we're using 0 for LT, we are using width/height for RB.
  RECT updateRect{0, 0, static_cast<long>(size.Width), static_cast<long>(size.Height)};
  POINT offset{0, 0};
  check_hresult(sisNativeWithD2D->BeginDraw(updateRect, __uuidof(IDXGISurface), dxgiSurface.put_void(), &offset));

  // Create render target.
  com_ptr<ID2D1Bitmap1> bitmap;
  check_hresult(deviceContext->CreateBitmapFromDxgiSurface(dxgiSurface.get(), nullptr, bitmap.put()));

  // Set context's render target.
  deviceContext->SetTarget(bitmap.get());

  // Draw using Direct2D context
  deviceContext->BeginDraw();

  auto transform = Numerics::make_float3x2_translation({static_cast<float>(offset.x), static_cast<float>(offset.y)});
  deviceContext->SetTransform(D2DHelpers::AsD2DTransform(transform));

  deviceContext->Clear(D2D1::ColorF(D2D1::ColorF::Black, 0.0f));

  Draw(DeviceContext(), size);

  HRESULT endDrawResult = deviceContext->EndDraw();
  HRESULT sisNativeEndDrawResult = sisNativeWithD2D->EndDraw();

  // If either draw call failed with D2DERR_RECREATE_TARGET, then discard the current device resources.
  if (endDrawResult == D2DERR_RECREATE_TARGET || sisNativeEndDrawResult == D2DERR_RECREATE_TARGET) {
    m_deviceManager.DiscardDeviceResources();
  }

  m_image.Source(surfaceImageSource);`;
  if (!out.includes(invalidateTarget)) throw new Error('SvgView.cpp: Invalidate body changed');
  out = out.replace(
    invalidateTarget,
    `  float scale = 1.0f;
  if (auto const root = XamlRoot()) {
    scale = (std::max)(1.0f, static_cast<float>(root.RasterizationScale()));
  }
  m_lastWidth = size.Width;
  m_lastHeight = size.Height;
  m_lastScale = scale;

  int32_t const pixelWidth = (std::max)(static_cast<int32_t>(1), static_cast<int32_t>(std::lround(size.Width * scale)));
  int32_t const pixelHeight = (std::max)(static_cast<int32_t>(1), static_cast<int32_t>(std::lround(size.Height * scale)));
  float const scaleX = static_cast<float>(pixelWidth) / size.Width;
  float const scaleY = static_cast<float>(pixelHeight) / size.Height;

  xaml::Media::Imaging::SurfaceImageSource surfaceImageSource(pixelWidth, pixelHeight);
  com_ptr<ISurfaceImageSourceNativeWithD2D> sisNativeWithD2D{surfaceImageSource.as<ISurfaceImageSourceNativeWithD2D>()};

  // Associate the Direct2D device with the SurfaceImageSource.
  com_ptr<ID2D1Device> device{get_self<D2DDevice>(Device())->Get()};
  sisNativeWithD2D->SetDevice(device.get());

  com_ptr<IDXGISurface> dxgiSurface;

  // RECT is a LTRB rect, but since we're using 0 for LT, we are using width/height for RB.
  RECT updateRect{0, 0, static_cast<long>(pixelWidth), static_cast<long>(pixelHeight)};
  POINT offset{0, 0};
  check_hresult(sisNativeWithD2D->BeginDraw(updateRect, __uuidof(IDXGISurface), dxgiSurface.put_void(), &offset));

  // Create render target.
  com_ptr<ID2D1Bitmap1> bitmap;
  check_hresult(deviceContext->CreateBitmapFromDxgiSurface(dxgiSurface.get(), nullptr, bitmap.put()));

  // Set context's render target.
  deviceContext->SetTarget(bitmap.get());
  deviceContext->SetDpi(96.0f, 96.0f);
  deviceContext->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

  // Draw using Direct2D context at physical pixel resolution.
  deviceContext->BeginDraw();

  auto transform = Numerics::make_float3x2_scale(scaleX, scaleY) *
      Numerics::make_float3x2_translation({static_cast<float>(offset.x), static_cast<float>(offset.y)});
  deviceContext->SetTransform(D2DHelpers::AsD2DTransform(transform));

  deviceContext->Clear(D2D1::ColorF(D2D1::ColorF::Black, 0.0f));

  Draw(DeviceContext(), size);

  HRESULT endDrawResult = deviceContext->EndDraw();
  HRESULT sisNativeEndDrawResult = sisNativeWithD2D->EndDraw();

  // If either draw call failed with D2DERR_RECREATE_TARGET, then discard the current device resources.
  if (endDrawResult == D2DERR_RECREATE_TARGET || sisNativeEndDrawResult == D2DERR_RECREATE_TARGET) {
    m_deviceManager.DiscardDeviceResources();
  }

  m_image.Width(size.Width);
  m_image.Height(size.Height);
  m_image.Stretch(xaml::Media::Stretch::Fill);
  m_image.Source(surfaceImageSource);`,
  );

  return out;
});

if (headerChanged || sourceChanged) {
  console.log('Patched react-native-svg Windows renderer for HiDPI display scaling.');
}
