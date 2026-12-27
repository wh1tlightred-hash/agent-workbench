using System.Windows;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using Workbench.Core;

namespace Workbench.Desktop;

internal sealed partial class Island : Window
{
    private readonly Action<string?, string?> open;
    private IslandState state = IslandState.From([]);
    private Point? origin;
    private bool expanded, dark;
    private Color accent;

    internal Island(Action<string?, string?> onOpen)
    {
        InitializeComponent();
        open = onOpen;
        Left = SystemParameters.WorkArea.Left + Math.Max(0, (SystemParameters.WorkArea.Width - 342) / 2);
        Top = SystemParameters.WorkArea.Top;
        SetTheme(false, Color.FromRgb(0,122,255));
        Update([]);
    }

    internal void SetTheme(bool isDark, Color accentColor)
    {
        dark = isDark;
        accent = accentColor;
        Color Pick(string light, string night) => (Color)ColorConverter.ConvertFromString(dark ? night : light);
        void Brush(string key, string light, string night) => Resources[key] = new SolidColorBrush(Pick(light, night));
        Brush("Ink","#16171B","#F7F7FA");
        Brush("Subtle","#63646C","#BDBDC7");
        Brush("Edge","#321C202F","#42FFFFFF");
        Brush("Track","#192D3240","#28FFFFFF");
        Brush("Hover","#19202530","#30FFFFFF");
        Brush("Wash","#0D202530","#14FFFFFF");
        Resources["Frost"] = new LinearGradientBrush(Pick("#FDFFFFFF","#FC37373C"),
            Pick("#F6F1F3F8","#FA202023"),80);
        Resources["Orb"] = new LinearGradientBrush(Mix(accent,Colors.White,.47),accent,75);
        Resources["Accent"] = new SolidColorBrush(Mix(accent,dark ? Colors.White : Colors.Black,dark ? .35 : .16));
        PaintStatus();
    }

    private static Color Mix(Color first, Color second, double weight) =>
        Color.FromRgb((byte)(first.R*(1-weight)+second.R*weight),
            (byte)(first.G*(1-weight)+second.G*weight),(byte)(first.B*(1-weight)+second.B*weight));

    private void PaintStatus()
    {
        var attention = new SolidColorBrush(dark ? Color.FromRgb(255,167,108) : Color.FromRgb(177,76,12));
        Resources["Signal"] = state.Status is "需处理" or "待验收" or "待核对" ? attention : Resources["Accent"];
        Failed.Foreground = state.Failed > 0 ? attention : (Brush)Resources["Ink"];
        Review.Foreground = state.Review > 0 ? attention : (Brush)Resources["Ink"];
    }

    internal void Update(List<Project> projects)
    {
        state = IslandState.From(projects);
        Headline.Text = state.Headline;
        Caption.Text = state.Caption;
        State.Text = state.Status;
        Active.Text = state.Running.ToString();
        Review.Text = state.Review.ToString();
        Failed.Text = state.Failed.ToString();
        // WPF dashes are expressed in multiples of the stroke width.
        Progress.StrokeDashArray = new DoubleCollection { Math.Max(.025,state.Fraction) * 17 * Math.PI, 60 };
        Progress.Opacity = state.Goal == null ? 0 : 1;
        Handle.ToolTip = state.Headline + "\n" + state.Caption + "\n点击打开，拖动调整位置";
        PaintStatus();
    }

    internal void Toggle() { if (IsVisible) Hide(); else Show(); }
    private void HideIsland(object sender, RoutedEventArgs e) => Hide();
    private void OpenWorkbench(object sender, RoutedEventArgs e) => open(state.Project, state.Goal);
    private void KeyPressed(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Escape) Hide();
    }

    private void ToggleDetails(object sender, RoutedEventArgs e)
    {
        expanded = !expanded;
        Expand.ToolTip = expanded ? "收起详情" : "展开详情";
        var duration = TimeSpan.FromMilliseconds(SystemParameters.ClientAreaAnimation ? 175 : 0);
        DoubleAnimation To(double end) => new(end, duration)
            { EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut } };
        if (expanded)
        {
            var area = System.Windows.Forms.Screen.FromHandle(new System.Windows.Interop.WindowInteropHelper(this).Handle)
                .WorkingArea;
            var delta = PointFromScreen(new Point(area.Left,area.Bottom)).Y - 196;
            if (delta < 0 && area.Height > 196 * VisualTreeHelper.GetDpi(this).DpiScaleY) Top += delta;
        }
        Chevron.BeginAnimation(RotateTransform.AngleProperty, To(expanded ? 180 : 0));
        Details.BeginAnimation(HeightProperty, To(expanded ? 113 : 0));
        Details.IsEnabled = expanded;
    }

    private void BeginMove(object sender, MouseButtonEventArgs e)
    {
        origin = e.GetPosition(this);
        Handle.CaptureMouse();
    }
    private void MoveOrDrag(object sender, MouseEventArgs e)
    {
        if (origin is not { } start || e.LeftButton != MouseButtonState.Pressed ||
            (start - e.GetPosition(this)).Length < 4) return;
        origin = null;
        Handle.ReleaseMouseCapture();
        DragMove();
    }
    private void ReleaseOrOpen(object sender, MouseButtonEventArgs e)
    {
        if (origin == null) return;
        origin = null;
        Handle.ReleaseMouseCapture();
        open(state.Project, state.Goal);
    }
}
